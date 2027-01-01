//! Store control and recovery. Each call opens its own SQL descriptors. The loop
//! does the socket I/O while the management worker waits for the matching reply.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use frt_ipc::{FileFd, Handle};
use frt_package::{self as pkg, DatabaseDecl, Manifest, format_hex_32};
use frt_sandbox::{Limits, systemd::StdioMode};
use frt_store::sync::Decision;
use frt_sync::crypto::{DeviceSecret, EpochKey};
use frt_sync::decide::Wish;
use frt_sync::identity::{DeviceCert, JoinRequest};
use frt_sync::message::LeaveRequest;
#[cfg(test)]
use frt_sync::names::Name;
use frt_sync::names::PersonCard;

use crate::govern::{self, Missing, Signatures};
use crate::grants::{DatabaseId, now_unix_secs};
use crate::install::{Context, Manager, Work};
use crate::person::Person;
use crate::process::{ExitReason, Process, ProcessTable, spawn_package_store, spawn_sync};
use crate::proto::{
    store_control::{Call, Reply},
    *,
};
use crate::spaces::SpaceEvent;
use crate::state::{find_app, find_database, stored_table_grant_from_package};

/// How often a decision is signed again because its number was taken.
const MAX_SIGNATURES: usize = 20;

pub(crate) fn file(dir: &Path, name: &str) -> io::Result<File> {
    pkg::open_package_file_nofollow(dir, name).map_err(io::Error::other)
}

pub(crate) fn fd(f: File) -> io::Result<FileFd> {
    FileFd::from_received(f.into()).map_err(|e| io::Error::other(format!("invalid file: {e:?}")))
}

pub(crate) fn queries(dir: &Path) -> io::Result<Option<FileFd>> {
    match pkg::open_package_file_nofollow(dir, pkg::QUERIES_PATH) {
        Ok(f) => fd(f).map(Some),
        Err(pkg::PackageError::Io(e)) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io::Error::other(e)),
    }
}

pub(crate) fn directory(path: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => File::open(path.parent().unwrap())?.sync_all(),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && path.symlink_metadata()?.is_dir() => {
            Ok(())
        }
        Err(e) => Err(e),
    }
}

pub(crate) fn schema_hash(dir: &Path) -> io::Result<[u8; 32]> {
    let mut h = blake3::Hasher::new();
    if io::copy(
        &mut file(dir, pkg::SCHEMA_PATH)?.take(pkg::MAX_SCHEMA_BYTES + 1),
        &mut h,
    )? > pkg::MAX_SCHEMA_BYTES
    {
        return Err(io::Error::other("schema too large"));
    }
    Ok(*h.finalize().as_bytes())
}

pub(crate) fn names(m: &Manifest) -> Vec<String> {
    m.databases.iter().map(|d| d.name.clone()).collect()
}

pub(crate) fn store_grant(
    db: Option<&DatabaseDecl>,
    choices: &GrantChoices,
    chosen: Option<&AppLimits>,
) -> io::Result<StoreGrant> {
    let tables = if let Some(db) = db {
        let optional = choices
            .accepted_optional
            .iter()
            .map(|s| pkg::parse_database_need(s, 1))
            .collect::<Result<Vec<_>, _>>()
            .map_err(io::Error::other)?;
        if optional.contains(&pkg::DatabaseNeed::OwnQueries) {
            return Err(io::Error::other("own queries unavailable"));
        }
        db.table_grants(&optional)
            .map_err(io::Error::other)?
            .iter()
            .map(stored_table_grant_from_package)
            .collect()
    } else {
        choices.explicit_tables.clone()
    };
    let limits = frt_store::grant::Limits::default();
    Ok(StoreGrant {
        spaces: choices.spaces.clone(),
        tables,
        query_ms: limits.query_ms,
        query_memory_bytes: limits.query_memory_bytes,
        indexes: limits.indexes,
        unread_ms: chosen.map_or(limits.unread_ms, |chosen| chosen.unread_ms.into()),
    })
}

/// The rights of a grant, from the manifest of its holder and the choices of the user.
pub(crate) fn grant_rights(manifest: &Manifest, grant: &GrantRecord) -> io::Result<StoreGrant> {
    let GrantObject::Database(id) = grant.object;
    let declared = manifest.databases.iter().find(|db| db.target.id() == id);
    let declared = match grant.from {
        // No manifest has these rights.
        GrantSource::PassedOnBy(_) => None,
        _ => Some(declared.ok_or_else(|| io::Error::other("grant missing from the manifest"))?),
    };
    store_grant(declared, &grant.choices, None)
}

/// As a developer would write it into the manifest.
pub(crate) fn table_text(grant: &StoredTableGrant) -> String {
    let condition = grant.condition.as_ref();
    let columns = |verb: &str, columns: &[String]| {
        let text = format!("{verb} {}({})", grant.table, columns.join(", "));
        (!columns.is_empty()).then_some(text)
    };
    let read = columns("read", &grant.read);
    let read = read.map(|text| condition.map_or(text.clone(), |it| format!("{text} where {it}")));
    let parts = [
        read,
        columns("insert", &grant.insert),
        columns("update", &grant.update),
        grant.delete.then(|| format!("delete {}", grant.table)),
    ];
    parts.into_iter().flatten().collect::<Vec<_>>().join(", ")
}

/// What a store learns about its own keys and the person.
fn open_call(
    person: &Person,
    db: &DatabaseRecord,
    card: Option<&PersonCard>,
    schema: FileFd,
) -> Call {
    let device = DeviceSecret::from_seed(db.device_seed.0);
    Call::Open {
        schema,
        device_seed: db.device_seed.clone(),
        cert: person.device_cert(&device).encode(),
        card: card.map(PersonCard::encode),
    }
}

// Reply::decode checks the method against the issued call.
pub(crate) fn status(reply: Reply) -> io::Result<()> {
    match reply {
        Reply::Check(StoreControlCheckReply::Ok)
        | Reply::Open(StoreControlOpenReply::Ok)
        | Reply::Install(StoreControlInstallReply::Ok)
        | Reply::OpenApp(StoreControlOpenAppReply::Ok)
        | Reply::ChangeGrant(StoreControlChangeGrantReply::Ok)
        | Reply::Remove(StoreControlRemoveReply::Removed { .. })
        | Reply::CreateSpace(StoreControlCreateSpaceReply::Ok)
        | Reply::Package(StoreControlPackageReply::Ok)
        | Reply::TurnAway(StoreControlTurnAwayReply::Ok)
        | Reply::SetCard(StoreControlSetCardReply::Ok)
        | Reply::Look(StoreControlLookReply::Ok)
        | Reply::Join(StoreControlJoinReply::Ok) => Ok(()),
        other => Err(io::Error::other(format!("store refused: {other:?}"))),
    }
}

fn manifest_in(dir: &Path) -> io::Result<Manifest> {
    let mut bytes = Vec::new();
    file(dir, pkg::MANIFEST_PATH)?
        .take(pkg::MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)?;
    pkg::parse_manifest_bytes(&bytes).map_err(io::Error::other)
}

impl Context {
    pub fn package(&self, app: &InstalledApp) -> PathBuf {
        self.apps.join(format_hex_32(&app.package_hash))
    }
    pub fn database(&self, id: &DatabaseId) -> PathBuf {
        self.databases.join(format_hex_32(id))
    }
    pub fn manifest(&self, app: &AppRecord) -> io::Result<Manifest> {
        let installed = app
            .installed
            .as_ref()
            .ok_or_else(|| io::Error::other("app not installed"))?;
        let m = manifest_in(&self.package(installed))?;
        if m.app.name != app.name
            || m.app.publisher != app.publisher
            || m.app.version != installed.version
        {
            return Err(io::Error::other("installed manifest does not match state"));
        }
        Ok(m)
    }

    fn open_store(
        &self,
        processes: &Mutex<ProcessTable>,
        db: &DatabaseRecord,
        card: Option<&PersonCard>,
        run: u64,
        cancelled: &AtomicBool,
    ) -> io::Result<Arc<Process>> {
        let name = format_hex_32(&db.id);
        // The files belong to one process at a time.
        let old = processes.lock().unwrap().store(&name);
        if let Some(old) = old {
            old.stop(ExitReason::Closed)?;
        }
        let dir = self.database(&db.id);
        let call = open_call(&self.person(), db, card, fd(file(&dir, pkg::SCHEMA_PATH)?)?);
        self.step("store starting");
        let (child, socket, listener) = spawn_package_store(
            &self.paths,
            &name,
            &dir,
            Limits::STORE_DEFAULT,
            StdioMode::Null,
        )?;
        let process = processes.lock().unwrap().insert_store(name, child);
        // Whoever cancels looks for the process afterwards, so one of the two ends it.
        let attached = if cancelled.load(Ordering::SeqCst) {
            Err(io::Error::other("no longer needed"))
        } else {
            (self.control).attach_store(run, Some(db.id), process.clone(), socket, listener)
        };
        if let Err(e) = attached {
            process.stop(ExitReason::Closed)?;
            return Err(e);
        }
        self.step("store started");
        status(self.control.rpc(run, call, self.times.open)?)?;
        self.step("store opened");
        Ok(process)
    }

    fn open_sync(
        &self,
        processes: &Mutex<ProcessTable>,
        run: u64,
        cancelled: &AtomicBool,
    ) -> io::Result<Arc<Process>> {
        // Two of them would use the same key and port.
        let old = processes.lock().unwrap().sync();
        if let Some(old) = old {
            old.stop(ExitReason::Closed)?;
        }
        let (child, socket, listener) = spawn_sync(&self.paths, &self.sync)?;
        let process = processes.lock().unwrap().insert_sync(child);
        let attached = if cancelled.load(Ordering::SeqCst) {
            Err(io::Error::other("no longer needed"))
        } else {
            (self.control).attach_sync(run, process.clone(), socket, listener)
        };
        if let Err(e) = attached {
            process.stop(ExitReason::Closed)?;
            return Err(e);
        }
        self.step("sync started");
        Ok(process)
    }
}

/// A thread that opens a store and stays until it ends.
pub(crate) struct Start {
    pub thread: JoinHandle<()>,
    /// Then it ends its process itself.
    pub cancelled: Arc<AtomicBool>,
}

impl Manager {
    // Only one defining database per package. Sync a temporary copy before the
    // reservation so a crash between write 1 and schema publication is repairable.
    pub fn stage_schema(&self, dir: &Path) -> io::Result<()> {
        let mut tmp = File::options()
            .write(true)
            .create_new(true)
            .mode(0o444)
            .custom_flags(libc::O_NOFOLLOW)
            .open(self.databases.join("schema.new"))?;
        io::copy(&mut file(dir, pkg::SCHEMA_PATH)?, &mut tmp)?;
        tmp.set_permissions(fs::Permissions::from_mode(0o444))?;
        tmp.sync_all()?;
        File::open(&self.databases)?.sync_all()?;
        self.step("schema staged");
        Ok(())
    }

    pub fn finish_schema(&self, db: &DatabaseRecord) -> io::Result<()> {
        let dir = self.database(&db.id);
        directory(&dir)?;
        let path = dir.join(pkg::SCHEMA_PATH);
        if !path.try_exists()? {
            let tmp = self.databases.join("schema.new");
            let mut reader = File::options()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&tmp)?;
            let mut hash = blake3::Hasher::new();
            io::copy(&mut reader, &mut hash)?;
            if hash.finalize().as_bytes() != &db.schema_hash {
                return Err(io::Error::other("missing database schema"));
            }
            self.step("database directory created");
            fs::rename(tmp, path)?;
            self.step("schema renamed");
            File::open(&dir)?.sync_all()?;
            File::open(&self.databases)?.sync_all()?;
        }
        if schema_hash(&dir)? != db.schema_hash {
            return Err(io::Error::other("database schema hash mismatch"));
        }
        Ok(())
    }

    /// Open the store on a thread of its own, because that can take long.
    pub fn start_store(&mut self, db: DatabaseId, run: u64) {
        let card = self.card();
        let started = find_database(&self.state, &db)
            .cloned()
            .ok_or_else(|| io::Error::other("unknown database"))
            .and_then(|record| {
                let cancelled = Arc::new(AtomicBool::new(false));
                let before = self.starts.remove(&db);
                let (context, processes) = (self.context.clone(), self.processes.clone());
                let (tx, stop) = (self.tx.clone(), cancelled.clone());
                let thread = thread::Builder::new()
                    .name("frt-store-start".into())
                    .spawn(move || {
                        if let Some(before) = before {
                            let _ = before.thread.join();
                        }
                        match context.open_store(&processes, &record, card.as_ref(), run, &stop) {
                            Ok(process) => {
                                let _ = tx.send(Work::StoreOpened { db, run });
                                // The kernel ends a sandbox together with the thread that started
                                // it, so sleep here as long as the store runs.
                                process.wait_end();
                            }
                            Err(e) => context.control.store_failed(db, run, e.to_string()),
                        }
                    })?;
                self.starts.insert(db, Start { thread, cancelled });
                Ok(())
            });
        if let Err(e) = started {
            self.control.store_failed(db, run, e.to_string());
        }
    }

    /// Start the sync service, also on a thread that stays until it ends.
    pub fn start_sync(&mut self, run: u64) {
        let cancelled = Arc::new(AtomicBool::new(false));
        let before = self.sync_start.take();
        let (context, processes) = (self.context.clone(), self.processes.clone());
        let stop = cancelled.clone();
        let thread = thread::Builder::new()
            .name("frt-sync-start".into())
            .spawn(move || {
                if let Some(before) = before {
                    let _ = before.thread.join();
                }
                match context.open_sync(&processes, run, &stop) {
                    Ok(process) => process.wait_end(),
                    Err(e) => context.control.sync_failed(run, e.to_string()),
                }
            });
        match thread {
            Ok(thread) => self.sync_start = Some(Start { thread, cancelled }),
            Err(e) => self.control.sync_failed(run, e.to_string()),
        }
    }

    /// Give a store the rights of the state as it is now. Until then, nobody gets a channel.
    pub fn store_opened(&mut self, db: DatabaseId, run: u64) {
        let state = self.state.clone();
        match self.reconcile(run, db, &state, None) {
            Ok(()) => {
                self.step("store reconciled");
                self.control.store_ready(db, run);
            }
            Err(e) => self.control.store_failed(db, run, e.to_string()),
        }
    }

    fn process(&self, db: DatabaseId) -> Option<Arc<Process>> {
        let processes = self.processes.lock().unwrap();
        processes.store(&format_hex_32(&db))
    }

    /// End a store that may have rights that it should not have. It starts again when needed.
    pub fn discard_store(&mut self, db: DatabaseId, run: u64) -> io::Result<()> {
        self.control.discard_store(run);
        self.process(db)
            .map_or(Ok(()), |p| p.stop(ExitReason::Closed))
    }

    /// The database was not installed after all. Afterwards nobody uses its files.
    pub fn abandon_store(&mut self, db: DatabaseId) -> io::Result<()> {
        let start = self.starts.remove(&db);
        if let Some(start) = &start {
            start.cancelled.store(true, Ordering::SeqCst);
        }
        self.control.forget(db)?;
        let process = (self.processes.lock().unwrap()).take_store(&format_hex_32(&db));
        let stopped = process.map_or(Ok(()), |p| p.stop(ExitReason::Closed));
        if let Some(start) = start {
            let _ = start.thread.join();
        }
        stopped
    }

    pub fn command(&self, run: u64, call: Call) -> io::Result<()> {
        status(self.control.rpc(run, call, self.times.command)?)
    }

    /// Decide something about the members of a space, see `Broker::govern`.
    pub fn govern(&mut self, id: DatabaseId, space: u64, wish: &Wish) -> io::Result<Decision> {
        let run = self.need_store(id)?;
        let record = find_database(&self.state, &id);
        let record = record.ok_or_else(|| io::Error::other("unknown database"))?;
        let device = DeviceSecret::from_seed(record.device_seed.0);
        for _ in 0..MAX_SIGNATURES {
            let call = Call::Govern {
                space,
                wish: wish.into(),
            };
            let missing = match self.control.rpc(run, call, self.times.command)? {
                Reply::Govern(StoreControlGovernReply::Sign {
                    number,
                    new_tag,
                    removed,
                }) => Missing {
                    number,
                    new_tag,
                    removed,
                },
                other => return Err(io::Error::other(format!("store refused: {other:?}"))),
            };
            let signed = govern::sign(&self.person(), &device, space, wish, &missing)?;
            let decision = self.decide(run, signed)?;
            if decision != Decision::Again {
                return Ok(decision);
            }
        }
        Ok(Decision::Again)
    }

    fn decide(&self, run: u64, signed: Signatures) -> io::Result<Decision> {
        let Signatures { ops, notices } = signed;
        let call = Call::Decide { ops, notices };
        match self.control.rpc(run, call, self.times.command)? {
            Reply::Decide(StoreControlDecideReply::Saved { number }) => {
                Ok(Decision::Saved { number })
            }
            Reply::Decide(StoreControlDecideReply::Again) => Ok(Decision::Again),
            other => Err(io::Error::other(format!("store refused: {other:?}"))),
        }
    }

    /// A device wants to join a space of this database. The store cannot be trusted, so only the
    /// invitations that the broker knows itself count.
    pub fn admit(&mut self, id: DatabaseId, request: Vec<u8>) -> io::Result<()> {
        let asked = JoinRequest::decode(&request).map_err(io::Error::other)?;
        let me = self.person().key();
        let role = (self.directory.lock()).admit(id, &asked, me, now_unix_secs());
        let run = self.need_store(id)?;
        let Some(role) = role else {
            return self.command(run, Call::TurnAway { request });
        };
        // Before the first signature, so that nobody else can use it after a crash.
        self.keep_spaces()?;
        // Whoever still shows the invitation can put it away.
        self.directory.log().tell(SpaceEvent::PairingChanged);
        let unknown = || io::Error::other("unknown database");
        let record = find_database(&self.state, &id).ok_or_else(unknown)?;
        let own = DeviceSecret::from_seed(record.device_seed.0);
        for _ in 0..MAX_SIGNATURES {
            let request = request.clone();
            match self
                .control
                .rpc(run, Call::Admit { request }, self.times.command)?
            {
                Reply::Admit(StoreControlAdmitReply::Done) => return Ok(()),
                Reply::Admit(StoreControlAdmitReply::Sign {
                    number,
                    adds_member,
                }) => {
                    let person = self.person();
                    let signed = govern::admit(&person, &own, &asked, role, number, adds_member);
                    let signed = signed.ok_or_else(|| {
                        io::Error::other("the store wants a new member without a role")
                    })?;
                    self.decide(run, signed)?;
                }
                Reply::Admit(StoreControlAdmitReply::Wrap { epoch, key }) => {
                    let key = EpochKey::from_bytes(key.0);
                    let DeviceCert { device, x25519, .. } = asked.cert;
                    let package =
                        (self.person()).key_package(asked.space, epoch, &key, device, x25519);
                    let package = package.map_err(io::Error::other)?.encode();
                    return self.command(run, Call::Package { package });
                }
                other => return Err(io::Error::other(format!("store refused: {other:?}"))),
            }
        }
        // The device asks again.
        Err(io::Error::other("own changes were always faster"))
    }

    /// A device has asked to be removed. Every owner's device hears that, and the first one does it.
    pub fn let_go(&mut self, id: DatabaseId, request: &[u8]) -> io::Result<()> {
        let request = LeaveRequest::decode(request).map_err(io::Error::other)?;
        request.verify().map_err(io::Error::other)?;
        let LeaveRequest {
            space,
            person,
            device,
            ..
        } = request;
        let me = self.person().key();
        let wish = {
            let spaces = self.directory.lock();
            let members = spaces.members(id, space).unwrap_or_default();
            let can = members
                .iter()
                .any(|member| member.person == me && (member.role.is_owner() || me == person));
            let member = members.iter().find(|member| member.person == person);
            match member {
                Some(member) if can && member.devices.contains(&device) => {
                    if member.devices.len() > 1 {
                        Wish::RemoveDevice { person, device }
                    } else {
                        Wish::RemoveMember { person }
                    }
                }
                _ => return Ok(()),
            }
        };
        self.govern(id, space, &wish).map(drop)
    }

    fn installed_apps(&self, run: u64) -> io::Result<Vec<AppGrant>> {
        match self.control.rpc(run, Call::Apps, self.times.command)? {
            Reply::Apps(StoreControlAppsReply::Installed { apps }) => Ok(apps),
            other => Err(io::Error::other(format!(
                "listing installed apps: {other:?}"
            ))),
        }
    }

    pub fn store_apps(&mut self, id: DatabaseId) -> io::Result<Vec<AppGrant>> {
        let run = self.need_store(id)?;
        self.installed_apps(run)
    }

    // Apps is a unary response. An oversized aggregate would make the store
    // impossible to reconcile on the next boot, even if every Install fits.
    pub fn check_capacity(
        &mut self,
        app_id: u64,
        manifest: &Manifest,
        state: &BrokerState,
    ) -> io::Result<()> {
        for db in &manifest.databases {
            let id = db.target.id();
            let Some(record) = state
                .grants
                .iter()
                .find(|g| g.holder == app_id && g.object == GrantObject::Database(id))
            else {
                continue;
            };
            let mut apps = if find_database(&self.state, &id).is_some() {
                self.store_apps(id)?
            } else {
                Vec::new()
            };
            apps.retain(|a| a.app_id != app_id);
            apps.push(AppGrant {
                app_id,
                grant: store_grant(Some(db), &record.choices, None)?,
            });
            Reply::Apps(StoreControlAppsReply::Installed { apps })
                .encode(1)
                .map_err(|_| io::Error::other("installed grants exceed the Apps reply limit"))?;
        }
        Ok(())
    }

    /// The state no longer has these rights. Only a running store still has to learn that. If it does
    /// not confirm in time, it ends, because the app must not keep its access.
    pub fn remove_rights(&mut self, id: DatabaseId, app_id: u64) -> io::Result<()> {
        let Some(run) = self.control.serving(id)? else {
            return Ok(());
        };
        if let Err(e) = self.command(run, Call::Remove { app_id }) {
            let name = format_hex_32(&id);
            eprintln!("frt-broker: store {name} did not remove app {app_id}, ending it: {e}");
            return self.discard_store(id, run);
        }
        self.step("rights removed");
        Ok(())
    }

    /// The persisted grant set is authoritative. Reopen even an unchanged grant
    /// because its package and query numbers may have changed.
    pub fn reconcile(
        &self,
        run: u64,
        id: DatabaseId,
        state: &BrokerState,
        only: Option<u64>,
    ) -> io::Result<()> {
        let current: HashMap<_, _> = self
            .installed_apps(run)?
            .into_iter()
            .map(|a| (a.app_id, a.grant))
            .collect();
        let wanted: HashMap<_, _> = state
            .grants
            .iter()
            .filter(|g| g.object == GrantObject::Database(id))
            .map(|g| (g.holder, g))
            .collect();
        for &app in current.keys() {
            if only.is_none_or(|a| a == app) && !wanted.contains_key(&app) {
                self.command(run, Call::Remove { app_id: app })?;
                self.step("rights removed");
            }
        }
        for (&app_id, grant) in &wanted {
            if only.is_some_and(|a| a != app_id) {
                continue;
            }
            let app =
                find_app(state, app_id).ok_or_else(|| io::Error::other("unknown grant holder"))?;
            let m = self.manifest(app)?;
            let installed = app.installed.as_ref().unwrap();
            let (path, package) = (self.package(installed), installed.package_hash);
            let declared = m.databases.iter().find(|db| db.target.id() == id);
            let passed = matches!(grant.from, GrantSource::PassedOnBy(_));
            let (db_name, db_names) = match declared {
                Some(db) => (db.name.clone(), names(&m)),
                None if passed => {
                    let name = grant
                        .choices
                        .passed_on_name
                        .clone()
                        .ok_or_else(|| io::Error::other("unnamed passed-on database"))?;
                    (name.clone(), vec![name])
                }
                None => return Err(io::Error::other("grant missing from installed manifest")),
            };
            let declaration = if passed { None } else { declared };
            let expected = store_grant(declaration, &grant.choices, app.limits.as_ref())?;
            let sql = || {
                if declared.is_some() {
                    queries(&path)
                } else {
                    Ok(None)
                }
            };
            match current.get(&app_id) {
                None => self.command(
                    run,
                    Call::Install {
                        app_id,
                        package,
                        grant: expected,
                        db_name: db_name.clone(),
                        db_names: db_names.clone(),
                        queries: sql()?,
                    },
                )?,
                Some(old) if old != &expected => self.command(
                    run,
                    Call::ChangeGrant {
                        app_id,
                        grant: expected,
                    },
                )?,
                _ => {}
            }
            self.step("rights written");
            // A store that was running has the old ones already.
            if only.is_none() {
                self.open_old(run, id, app_id, package, passed.then_some(&db_name))?;
            }
            self.command(
                run,
                Call::OpenApp {
                    app_id,
                    package,
                    old: false,
                    db_name,
                    db_names,
                    queries: sql()?,
                },
            )?;
            self.step("queries opened");
        }
        Ok(())
    }

    /// An update does not end the processes of the old package. Their queries are opened too, if that is
    /// still possible with the new rights. If not, they get no channel until they start again.
    fn open_old(
        &self,
        run: u64,
        id: DatabaseId,
        app_id: u64,
        installed: [u8; 32],
        passed: Option<&String>,
    ) -> io::Result<()> {
        for package in self.control.running(app_id)? {
            let path = self.apps.join(format_hex_32(&package));
            if package == installed || !path.try_exists()? {
                continue;
            }
            let (db_name, db_names, queries) = match passed {
                Some(name) => (name.clone(), vec![name.clone()], None),
                None => {
                    let m = manifest_in(&path)?;
                    let mut all = m.databases.iter();
                    let Some(db) = all.find(|db| db.target.id() == id) else {
                        continue;
                    };
                    (db.name.clone(), names(&m), queries(&path)?)
                }
            };
            let call = Call::OpenApp {
                app_id,
                package,
                old: true,
                queries,
                db_name,
                db_names,
            };
            if let Err(e) = self.command(run, call) {
                eprintln!("frt-broker: the old package of app {app_id}: {e}");
            }
        }
        Ok(())
    }
}

#[test]
fn a_store_learns_nothing_about_the_key_of_the_person() {
    let dir = std::env::temp_dir().join(format!("frt-open-call-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let person = Person::open(&dir, true).unwrap();
    let seed = fs::read(dir.join("person")).unwrap()[8..40].to_vec();
    fs::write(dir.join("schema.sql"), "").unwrap();
    let schema = fd(File::open(dir.join("schema.sql")).unwrap()).unwrap();
    fs::remove_dir_all(&dir).unwrap();
    let card = person.card(Name::new("Ana").unwrap(), 1);
    let db = DatabaseRecord {
        id: [1; 32],
        defining_app: 1,
        name: "tasks".into(),
        device_seed: frt_ipc::Secret32([0xc7; 32]),
        schema_hash: [2; 32],
    };
    let call = open_call(&person, &db, Some(&card), schema);
    for text in [
        format!("{call:?}"),
        format!("{db:?}"),
        format!("{person:?}"),
    ] {
        assert!(
            !text.contains("199, 199") && !text.contains("c7c7"),
            "{text}"
        );
        assert!(!text.contains(&format!("{:?}", &seed[..4])[1..8]), "{text}");
    }
    let (_, bytes, _) = call.encode(1).unwrap();
    let contains = |secret: &[u8]| {
        bytes
            .windows(8)
            .any(|part| secret.windows(8).any(|s| s == part))
    };
    assert!(contains(&db.device_seed.0) && contains(&person.key().0));
    assert!(!contains(&seed));
}
