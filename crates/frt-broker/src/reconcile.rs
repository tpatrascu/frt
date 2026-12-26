//! Store control and recovery. Each call opens its own SQL descriptors. The loop
//! does the socket I/O while the management worker waits for the matching reply.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use frt_ipc::{FileFd, Handle, Socket};
use frt_package::{self as pkg, DatabaseDecl, Manifest, format_hex_32};
use frt_sandbox::{Limits, SeccompListener, systemd::StdioMode};

use crate::grants::DatabaseId;
use crate::install::Manager;
use crate::process::{ExitReason, Process, spawn_checker, spawn_package_store};
use crate::proto::{
    store_control::{Call, Reply},
    *,
};
use crate::state::{find_app, stored_table_grant_from_package};

fn file(dir: &Path, name: &str) -> io::Result<File> {
    pkg::open_package_file_nofollow(dir, name).map_err(io::Error::other)
}

fn fd(f: File) -> io::Result<FileFd> {
    FileFd::from_received(f.into()).map_err(|e| io::Error::other(format!("invalid file: {e:?}")))
}

fn queries(dir: &Path) -> io::Result<Option<FileFd>> {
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

fn names(m: &Manifest) -> Vec<String> {
    m.databases.iter().map(|d| d.name.clone()).collect()
}

pub(crate) fn store_grant(
    db: Option<&DatabaseDecl>,
    choices: &GrantChoices,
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
    })
}

// Reply::decode checks the method against the issued call.
fn status(reply: Reply) -> io::Result<()> {
    match reply {
        Reply::Check(StoreControlCheckReply::Ok)
        | Reply::Open(StoreControlOpenReply::Ok)
        | Reply::Install(StoreControlInstallReply::Ok)
        | Reply::OpenApp(StoreControlOpenAppReply::Ok)
        | Reply::ChangeGrant(StoreControlChangeGrantReply::Ok)
        | Reply::Remove(StoreControlRemoveReply::Removed { .. })
        | Reply::CreateSpace(StoreControlCreateSpaceReply::Ok)
        | Reply::SetRole(StoreControlSetRoleReply::Ok) => Ok(()),
        other => Err(io::Error::other(format!("store refused: {other:?}"))),
    }
}

impl Manager {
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
        let dir = self.package(installed);
        let mut bytes = Vec::new();
        file(&dir, pkg::MANIFEST_PATH)?
            .take(pkg::MAX_MANIFEST_BYTES + 1)
            .read_to_end(&mut bytes)?;
        let m = pkg::parse_manifest_bytes(&bytes).map_err(io::Error::other)?;
        if m.app.name != app.name
            || m.app.publisher != app.publisher
            || m.app.version != installed.version
        {
            return Err(io::Error::other("installed manifest does not match state"));
        }
        Ok(m)
    }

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

    pub fn check(
        &mut self,
        schema: &Path,
        package: &Path,
        m: &Manifest,
        db: &DatabaseDecl,
        grant: StoreGrant,
    ) -> io::Result<()> {
        let call = Call::Check {
            schema: fd(file(schema, pkg::SCHEMA_PATH)?)?,
            queries: queries(package)?,
            db_name: db.name.clone(),
            db_names: names(m),
            grant,
        };
        let (child, socket, listener) = spawn_checker(&self.paths, StdioMode::Null)?;
        let process = Process::new(child);
        let checked = self.run_checker(call, &process, socket, listener);
        // Also if it has ended by itself, so that no scope is left.
        process.stop(ExitReason::Closed)?;
        checked
    }

    fn run_checker(
        &mut self,
        call: Call,
        process: &Arc<Process>,
        socket: Socket,
        listener: SeccompListener,
    ) -> io::Result<()> {
        let index = self.next_id();
        self.control
            .attach_store(index, None, Arc::clone(process), socket, listener)?;
        self.step("checker started");
        let reply = self.control.rpc(index, call)?;
        let exit = process.wait(Duration::from_secs(5))?;
        if !exit.is_some_and(|e| e.status.success()) {
            return Err(io::Error::other(format!("checker failed: {exit:?}")));
        }
        status(reply)
    }

    pub fn start_store(&mut self, db: &DatabaseRecord) -> io::Result<()> {
        let name = format_hex_32(&db.id);
        let dir = self.database(&db.id);
        let call = Call::Open {
            schema: fd(file(&dir, pkg::SCHEMA_PATH)?)?,
            device_key: db.device_key,
        };
        let (child, socket, listener) = spawn_package_store(
            &self.paths,
            &name,
            &dir,
            Limits::STORE_DEFAULT,
            StdioMode::Null,
        )?;
        let index = self.next_id();
        let process = self.processes.lock().unwrap().insert_store(name, child);
        let opened = (self.control)
            .attach_store(index, Some(db.id), process, socket, listener)
            .and_then(|()| {
                self.step("store started");
                status(self.control.rpc(index, call)?)
            });
        if let Err(e) = opened {
            let _ = self.stop_store(db.id);
            return Err(e);
        }
        self.stores.insert(db.id, index);
        self.step("store opened");
        Ok(())
    }

    pub fn stop_store(&mut self, id: DatabaseId) -> io::Result<()> {
        self.stores.remove(&id);
        let process = self
            .processes
            .lock()
            .unwrap()
            .take_store(&format_hex_32(&id));
        process.map_or(Ok(()), |p| p.stop(ExitReason::Closed))
    }

    fn rpc(&self, id: DatabaseId, call: Call) -> io::Result<Reply> {
        let index = self
            .stores
            .get(&id)
            .ok_or_else(|| io::Error::other("store not running"))?;
        self.control.rpc(*index, call)
    }
    pub fn command(&self, id: DatabaseId, call: Call) -> io::Result<()> {
        status(self.rpc(id, call)?)
    }
    pub fn store_apps(&self, id: DatabaseId) -> io::Result<Vec<AppGrant>> {
        match self.rpc(id, Call::Apps)? {
            Reply::Apps(StoreControlAppsReply::Installed { apps }) => Ok(apps),
            other => Err(io::Error::other(format!(
                "listing installed apps: {other:?}"
            ))),
        }
    }

    // Apps is a unary response. An oversized aggregate would make the store
    // impossible to reconcile on the next boot, even if every Install fits.
    pub fn check_capacity(
        &self,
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
            let mut apps = if self.stores.contains_key(&id) {
                self.store_apps(id)?
            } else {
                Vec::new()
            };
            apps.retain(|a| a.app_id != app_id);
            apps.push(AppGrant {
                app_id,
                grant: store_grant(Some(db), &record.choices)?,
            });
            Reply::Apps(StoreControlAppsReply::Installed { apps })
                .encode(1)
                .map_err(|_| io::Error::other("installed grants exceed the Apps reply limit"))?;
        }
        Ok(())
    }

    pub fn remove_rights(&mut self, id: DatabaseId, app_id: u64) -> io::Result<()> {
        if let Err(e) = self.command(id, Call::Remove { app_id }) {
            let stop = self.stop_store(id);
            return Err(io::Error::other(format!(
                "Remove for app {app_id} failed ({e}), stopping store {}: {stop:?}",
                format_hex_32(&id)
            )));
        }
        self.step("rights removed");
        Ok(())
    }

    /// The persisted grant set is authoritative. Reopen even an unchanged grant
    /// because its package and query numbers may have changed.
    pub fn reconcile(
        &mut self,
        id: DatabaseId,
        state: &BrokerState,
        only: Option<u64>,
    ) -> io::Result<()> {
        let current: HashMap<_, _> = self
            .store_apps(id)?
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
                self.remove_rights(id, app)?;
            }
        }
        for (&app_id, grant) in &wanted {
            if only.is_some_and(|a| a != app_id) {
                continue;
            }
            let app =
                find_app(state, app_id).ok_or_else(|| io::Error::other("unknown grant holder"))?;
            let m = self.manifest(app)?;
            let path = self.package(app.installed.as_ref().unwrap());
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
            let expected = store_grant(if passed { None } else { declared }, &grant.choices)?;
            let sql = || {
                if declared.is_some() {
                    queries(&path)
                } else {
                    Ok(None)
                }
            };
            match current.get(&app_id) {
                None => self.command(
                    id,
                    Call::Install {
                        app_id,
                        grant: expected,
                        db_name: db_name.clone(),
                        db_names: db_names.clone(),
                        queries: sql()?,
                    },
                )?,
                Some(old) if old != &expected => self.command(
                    id,
                    Call::ChangeGrant {
                        app_id,
                        grant: expected,
                    },
                )?,
                _ => {}
            }
            self.step("rights written");
            self.command(
                id,
                Call::OpenApp {
                    app_id,
                    db_name,
                    db_names,
                    queries: sql()?,
                },
            )?;
            self.step("queries opened");
        }
        Ok(())
    }
}
