//! Offers. A package is unpacked and checked on the thread of the caller, one at a time, so that
//! the management worker stays free for revoking. Only the worker changes the state.
//! Offers own their staging directories and cannot be replayed across brokers.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use frt_ipc::Socket;
use frt_package::{
    self as pkg, DatabaseDecl, DatabaseSource, Manifest, NeedsChange, NeedsDiff, PackageReader,
    Right, StagedPackage, UnsupportedItem,
};
use frt_sandbox::{SeccompListener, systemd::StdioMode};

use crate::{
    Broker,
    grants::*,
    install::{Choices, Context, DatabaseChoice},
    process::{ExitReason, Process, spawn_checker},
    proto::{store_control::Call, *},
    reconcile::{fd, file, names, queries, schema_hash, status, store_grant},
    state::*,
};

/// A successful offer means every declared database passed the sandboxed checker.
/// Dropping it or calling decline removes its staging tree.
#[derive(Debug)]
pub struct Offer {
    pub(crate) stage: StagedPackage,
    pub(crate) owner: Arc<()>,
    /// What was looked at, see [`what_matters`].
    pub(crate) state: Box<BrokerState>,
    pub(crate) manifest: Manifest,
    new_publisher: bool,
    pub(crate) previous_version: Option<u64>,
    diff: Option<NeedsDiff>,
    unavailable: Vec<UnsupportedItem>,
    choices: Choices,
}

impl Offer {
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
    pub fn new_publisher(&self) -> bool {
        self.new_publisher
    }
    pub fn previous_version(&self) -> Option<u64> {
        self.previous_version
    }
    pub fn needs_diff(&self) -> Option<&NeedsDiff> {
        self.diff.as_ref()
    }
    pub fn unavailable(&self) -> &[UnsupportedItem] {
        &self.unavailable
    }
    pub fn choices(&self) -> &Choices {
        &self.choices
    }
    pub fn decline(self) -> io::Result<()> {
        self.stage.decline().map_err(io::Error::other)
    }
}

#[derive(Debug)]
pub enum Update {
    Installed(AppId),
    Offer(Box<Offer>),
}

pub(crate) struct Offers {
    context: Arc<Context>,
    running: Mutex<()>,
    stopped: AtomicBool,
}

/// Fails at the next read once offers are stopped.
struct Stoppable<'a>(File, &'a Offers);

impl Read for Stoppable<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.1.go_on()?;
        self.0.read(buf)
    }
}

pub(crate) fn stale() -> io::Error {
    io::Error::other("stale offer")
}

impl Broker {
    /// Unpack and check a package. Waits for an offer that is already running, but holds up nothing
    /// else.
    pub fn offer(&self, path: impl AsRef<Path>) -> io::Result<Offer> {
        let offers = self.offers()?;
        let _one = offers.begin()?;
        self.examine(offers, offers.unpack(path.as_ref())?)
    }

    pub fn accept(&self, offer: Offer, choices: Choices) -> io::Result<AppId> {
        self.accept_current(offer, choices)?.map_err(|_| stale())
    }

    /// Gives the offer back if the state has changed since.
    pub(crate) fn accept_current(
        &self,
        offer: Offer,
        mut choices: Choices,
    ) -> io::Result<Result<AppId, Box<Offer>>> {
        for (name, default) in &offer.choices.databases {
            choices
                .databases
                .entry(name.clone())
                .or_insert_with(|| default.clone());
        }
        if choices != offer.choices {
            let offers = self.offers()?;
            let _one = offers.begin()?;
            let state = self.state()?;
            if !offers.context.is_current(&offer, &state) {
                return Ok(Err(Box::new(offer)));
            }
            offers.check_choices(&offer, &choices, &state)?;
        }
        self.finish(offer, choices, false)
    }

    /// Look at the same files once more, after the state has changed.
    pub(crate) fn offer_again(&self, offer: Offer) -> io::Result<Offer> {
        let offers = self.offers()?;
        let _one = offers.begin()?;
        self.examine(offers, offer.stage)
    }

    /// Install a non-growing update immediately. New identities and grown needs
    /// return an offer and leave the installed version untouched.
    pub fn update(&self, path: impl AsRef<Path>) -> io::Result<Update> {
        let offers = self.offers()?;
        let _one = offers.begin()?;
        let mut stage = offers.unpack(path.as_ref())?;
        // Nobody has decided anything yet, so if the state changed meanwhile, for example because a
        // grant expired, look at the same files once more.
        for _ in 0..2 {
            let offer = self.examine(offers, stage)?;
            if (offer.diff.as_ref()).is_none_or(|d| d.change == NeedsChange::Grew) {
                return Ok(Update::Offer(Box::new(offer)));
            }
            let choices = offer.choices.clone();
            match self.finish(offer, choices, true)? {
                Ok(app) => return Ok(Update::Installed(app)),
                Err(offer) => stage = offer.stage,
            }
        }
        Err(stale())
    }

    /// Stop a running offer at its next read, and refuse new ones. Nothing of it is left. The
    /// broker cannot be dropped while another thread waits for an offer, so call this before.
    pub fn stop_offers(&self) {
        if let Some(offers) = &self.offers {
            offers.stopped.store(true, Ordering::Relaxed);
        }
    }

    fn offers(&self) -> io::Result<&Offers> {
        self.offers
            .as_ref()
            .ok_or_else(|| io::Error::other("fixed broker has no packages"))
    }

    /// The copy of the state is made only now, because unpacking takes longest and needs none.
    fn examine(&self, offers: &Offers, stage: StagedPackage) -> io::Result<Offer> {
        offers.examine(stage, &self.state()?)
    }

    /// Let the worker install. Gives the offer back if the state has changed since.
    fn finish(
        &self,
        offer: Offer,
        choices: Choices,
        silent: bool,
    ) -> io::Result<Result<AppId, Box<Offer>>> {
        self.manage(move |m| {
            if m.is_current(&offer) {
                m.accept(offer, choices, silent).map(Ok)
            } else {
                Ok(Err(Box::new(offer)))
            }
        })
    }
}

/// The state without what says nothing about apps and their rights. The UI service stores its windows
/// while the user reads the page of an offer.
pub(crate) fn what_matters(state: &BrokerState) -> BrokerState {
    BrokerState {
        generation: 0,
        layout: Vec::new(),
        ..state.clone()
    }
}

impl Offers {
    pub fn new(context: Arc<Context>) -> Self {
        Self {
            context,
            running: Mutex::new(()),
            stopped: AtomicBool::new(false),
        }
    }

    fn go_on(&self) -> io::Result<()> {
        if self.stopped.load(Ordering::Relaxed) {
            return Err(io::Error::other("offers are stopped"));
        }
        Ok(())
    }

    fn begin(&self) -> io::Result<MutexGuard<'_, ()>> {
        let one = self.running.lock().unwrap_or_else(|e| e.into_inner());
        self.go_on()?;
        Ok(one)
    }

    fn unpack(&self, path: &Path) -> io::Result<StagedPackage> {
        let reader = PackageReader::open(Stoppable(File::open(path)?, self));
        let stage = reader
            .and_then(|r| pkg::unpack_reader(r, &self.context.apps))
            .map_err(io::Error::other)?;
        self.context.step("package unpacked");
        Ok(stage)
    }

    fn examine(&self, stage: StagedPackage, state: &BrokerState) -> io::Result<Offer> {
        let manifest = stage.header().parse_manifest().map_err(io::Error::other)?;
        let support = manifest.check_runtime_support();
        support.ensure_installable().map_err(io::Error::other)?;
        let key = &manifest.app.publisher;
        let old =
            find_app_by_identity(state, key, &manifest.app.name).filter(|a| a.installed.is_some());
        let installed = old.and_then(|a| a.installed.as_ref());
        if installed.is_some_and(|i| i.version >= manifest.app.version) {
            return Err(io::Error::other("update version must increase"));
        }
        let diff = old
            .map(|a| self.context.manifest(a).map(|m| m.compare_needs(&manifest)))
            .transpose()?;
        let keep = |right, allowed: fn(&InstalledApp) -> bool| {
            manifest.rights.needs.contains(&right)
                || (manifest.rights.optional.contains(&right) && installed.is_some_and(allowed))
        };
        let mut choices = Choices {
            allow_jit: keep(Right::Jit, |i| i.allow_jit),
            allow_background: keep(Right::Background, |i| i.allow_background),
            ..Choices::default()
        };
        let mut targets = HashSet::new();
        for db in &manifest.databases {
            let id = db.target.id();
            if !targets.insert(id) {
                return Err(io::Error::other("duplicate database target"));
            }
            let mut choice = DatabaseChoice::default();
            if let Some(app) = old
                && let Some(g) = state
                    .grants
                    .iter()
                    .find(|g| g.holder == app.id && g.object == GrantObject::Database(id))
            {
                if matches!(g.from, GrantSource::PassedOnBy(_)) {
                    return Err(io::Error::other("database already granted by another app"));
                }
                choice.spaces = g.choices.spaces.clone();
                choice.until = g.until.clone();
                let previous = g
                    .choices
                    .accepted_optional
                    .iter()
                    .map(|s| pkg::parse_database_need(s, 1))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(io::Error::other)?;
                choice.accepted_optional = db.preserve_accepted_optional(&previous);
            }
            choices.databases.insert(db.name.clone(), choice);
        }
        let offer = Offer {
            owner: self.context.owner.clone(),
            state: Box::new(what_matters(state)),
            new_publisher: !is_known_publisher(state, key),
            previous_version: installed.map(|i| i.version),
            diff,
            manifest,
            stage,
            unavailable: support.unavailable_optional,
            choices,
        };
        self.check_choices(&offer, &offer.choices, state)?;
        Ok(offer)
    }

    fn check_choices(
        &self,
        offer: &Offer,
        choices: &Choices,
        state: &BrokerState,
    ) -> io::Result<()> {
        let m = &offer.manifest;
        for (right, allowed) in [
            (Right::Jit, choices.allow_jit),
            (Right::Background, choices.allow_background),
        ] {
            let needed = m.rights.needs.contains(&right);
            if allowed && !needed && !m.rights.optional.contains(&right) {
                return Err(io::Error::other(format!("{right} not declared")));
            }
            if !allowed && needed {
                return Err(io::Error::other(format!("{right} required")));
            }
        }
        if choices
            .databases
            .keys()
            .any(|name| m.database_by_name(name).is_none())
        {
            return Err(io::Error::other("unknown database choice"));
        }
        let dir = offer.stage.staging_dir();
        for db in &m.databases {
            let id = db.target.id();
            let existing = find_database(state, &id);
            let schema = match db.source {
                DatabaseSource::Defines { .. } => {
                    if let Some(saved) = existing
                        && (saved.schema_hash != schema_hash(dir)?
                            || saved.schema_hash != schema_hash(&self.context.database(&id))?)
                    {
                        return Err(io::Error::other("schema changes are not supported"));
                    }
                    dir.to_owned()
                }
                DatabaseSource::Uses(_) => {
                    if existing.is_none() {
                        return Err(io::Error::other(format!("unknown database {}", db.target)));
                    }
                    self.context.database(&id)
                }
            };
            let choice = &choices.databases[&db.name];
            let grant = store_grant(Some(db), &choice.record(), None)?;
            self.go_on()?;
            self.check(&schema, dir, m, db, grant)?;
        }
        Ok(())
    }

    fn check(
        &self,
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
        let (child, socket, listener) = spawn_checker(&self.context.paths, StdioMode::Null)?;
        let process = Process::new(child);
        let checked = self.run_checker(call, &process, socket, listener);
        // Also if it has ended by itself, so that no scope is left.
        process.stop(ExitReason::Closed)?;
        checked
    }

    fn run_checker(
        &self,
        call: Call,
        process: &Arc<Process>,
        socket: Socket,
        listener: SeccompListener,
    ) -> io::Result<()> {
        let context = &self.context;
        let index = context.next_id();
        context
            .control
            .attach_store(index, None, Arc::clone(process), socket, listener)?;
        context.step("checker started");
        let reply = context.control.rpc(index, call, context.times.open)?;
        let exit = process.wait(context.times.open)?;
        if !exit.is_some_and(|e| e.status.success()) {
            return Err(io::Error::other(format!("checker failed: {exit:?}")));
        }
        status(reply)
    }
}
