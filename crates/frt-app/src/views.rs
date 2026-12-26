//! All views of an app, which always show the same version as the rows that they read.

use std::any::Any;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use arrow_array::RecordBatch;
use fdb_query::exec::batch::ExecBatch;
use fdb_query::local::LocalLimits;

use crate::background::Worker;
use crate::bundle::{Bundle, BundleError, Change, ChangeSummary, Version};
use crate::local::{
    Built, Cancel, DEFAULT_MEMORY_BYTES, InputRows, LocalViewTable, ViewError, ViewState,
};
use crate::overlay::StageOverlay;
use crate::query::{LiveQuery, QueryInfo, ViewQuery};
use crate::source::{InputChange, SourceReport, ViewSource};

type No = u64;

/// Finds a live query in its [`LocalViewSet`].
pub struct SourceId<S> {
    no: No,
    of: PhantomData<fn() -> S>,
}

/// Finds a view in its [`LocalViewSet`].
pub struct ViewId<R> {
    no: No,
    of: PhantomData<fn() -> R>,
}

impl<S> fmt::Debug for SourceId<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SourceId({})", self.no)
    }
}

impl<R> fmt::Debug for ViewId<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ViewId({})", self.no)
    }
}

/// What a view reads: a live query or another view.
#[derive(Debug, Clone, Copy)]
pub struct Input(No);

impl<S> From<&SourceId<S>> for Input {
    fn from(id: &SourceId<S>) -> Self {
        Self(id.no)
    }
}

impl<R> From<&ViewId<R>> for Input {
    fn from(id: &ViewId<R>) -> Self {
        Self(id.no)
    }
}

/// Live queries, and the views that read them.
///
/// Everything that arrives for one version goes into one [update](LocalViewSet::update). Afterwards,
/// a list and the views over it show the same version, with the same staged changes.
///
/// ```
/// # mod schema { frt_app::schema!("tests/schema.sql"); }
/// # use schema::ListId;
/// use frt_app::{Change, LocalViewSet, Version};
///
/// frt_app::queries! {
///     #![schema = "tests/schema.sql"]
///     live_query! {
///         OpenTasks(list: ListId) -> TaskRow { key: (space, id), order: pos }
///         = "SELECT space, id, title, pos FROM tasks
///            WHERE space = $list.space AND list = $list.id AND NOT done"
///     }
///     local_view! {
///         Found(text: String) -> FoundRow { key: (space, id), order: pos }
///         = "SELECT space, id, title, pos FROM OpenTasks WHERE title ILIKE '%' || $text || '%'"
///     }
/// }
///
/// # fn main() -> Result<(), frt_app::ViewError> {
/// let mut views = LocalViewSet::new();
/// let tasks = views.add_source(OpenTasks { list: ListId { space: 1, id: 7 } });
/// let found = views.add_view(Found { text: "milk".into() }, &[(&tasks).into()])?;
///
/// let mut update = views.update(Version(1))?;
/// update.bundle(&tasks, Change::Snapshot(Vec::new()));
/// update.finish();
/// assert_eq!(views.view(&found).table().len(), 0);
/// # Ok(())
/// # }
/// ```
///
/// **If a view fails,** for example because its memory is used up, it keeps its last rows, and so
/// does everything that reads it. [`rebuild`](LocalViewSet::rebuild) computes it again. Other views
/// go on.
#[derive(Default)]
pub struct LocalViewSet {
    version: Version,
    staged: StageOverlay,
    /// What a view reads has a lower number than the view.
    sources: BTreeMap<No, Box<dyn AnySource>>,
    views: BTreeMap<No, Box<dyn AnyView>>,
    next: No,
}

/// What a view reads, by the name in its SQL.
type Inputs = Vec<(String, No)>;

trait AnySource {
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
    fn info(&self) -> QueryInfo;
    fn is_ready(&self) -> bool;
    fn rows(&self) -> Result<Vec<RecordBatch>, ViewError>;
    fn update(
        &mut self,
        version: Version,
        bundle: Option<Bundle>,
        staged: Option<&StageOverlay>,
    ) -> (InputChange, Box<dyn Any>);
}

impl<S: LiveQuery> AnySource for ViewSource<S> {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn info(&self) -> QueryInfo {
        S::INFO
    }

    fn is_ready(&self) -> bool {
        ViewSource::is_ready(self)
    }

    fn rows(&self) -> Result<Vec<RecordBatch>, ViewError> {
        ViewSource::rows(self)
    }

    fn update(
        &mut self,
        version: Version,
        bundle: Option<Bundle>,
        staged: Option<&StageOverlay>,
    ) -> (InputChange, Box<dyn Any>) {
        let (change, report) = ViewSource::update(self, version, bundle, staged);
        (change, Box::new(report))
    }
}

/// A view in the set.
struct Node<R: ViewQuery> {
    view: LocalViewTable<R>,
    inputs: Inputs,
    pending: Option<Pending<R>>,
}

/// New parameters that a second thread computes the view for.
struct Pending<R: ViewQuery> {
    result: Receiver<Result<Built<R>, ViewError>>,
    cancel: Cancel,
    /// What has changed since it got its rows.
    missed: Vec<(Version, Vec<(String, ExecBatch)>)>,
    /// Its rows were replaced.
    outdated: bool,
}

impl<R: ViewQuery> Drop for Pending<R> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// What has happened to the inputs of a view, and to its rows.
struct Step<'a> {
    version: Version,
    /// `None` while one of them is not ready.
    changes: Option<Vec<(&'a str, &'a InputChange)>>,
    rows: &'a dyn Fn(&Inputs) -> Result<InputRows, ViewError>,
}

trait AnyView {
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
    fn info(&self) -> QueryInfo;
    fn inputs(&self) -> &Inputs;
    fn is_ready(&self) -> bool;
    fn rows(&self) -> Result<Vec<RecordBatch>, ViewError>;
    /// Returns what has changed for views that read this one, and what to report.
    fn update(&mut self, step: Step<'_>) -> (InputChange, Option<Box<dyn Any>>);
}

impl<R: ViewQuery> Node<R> {
    /// Compute it from all rows. If that fails, nothing has changed.
    fn build(&mut self, query: R, step: &Step<'_>) -> Result<ChangeSummary<R::Key>, ViewError> {
        let rows = (step.rows)(&self.inputs)?;
        let built = self.view.build(query, step.version, &rows)?;
        Ok(self.view.show(built))
    }

    /// Remember a change for the view that is being computed.
    fn miss(&mut self, step: &Step<'_>) {
        let Some(pending) = &mut self.pending else {
            return;
        };
        let mut missed = Vec::new();
        for (name, change) in step.changes.iter().flatten() {
            match change {
                InputChange::Replaced => pending.outdated = true,
                InputChange::Rows(rows) => {
                    missed.extend(rows.iter().map(|rows| (name.to_string(), rows.clone())));
                }
            }
        }
        if step.changes.is_none() || pending.outdated {
            pending.outdated = true;
            pending.cancel.store(true, Ordering::Relaxed);
            pending.missed.clear();
            return;
        }
        pending.missed.push((step.version, missed));
    }
}

impl<R: ViewQuery + Clone> AnyView for Node<R> {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn info(&self) -> QueryInfo {
        R::INFO
    }

    fn inputs(&self) -> &Inputs {
        &self.inputs
    }

    fn is_ready(&self) -> bool {
        self.view.state() == ViewState::Current
    }

    fn rows(&self) -> Result<Vec<RecordBatch>, ViewError> {
        Ok(self.view.table().own_batches(|_| false, false)?)
    }

    fn update(&mut self, step: Step<'_>) -> (InputChange, Option<Box<dyn Any>>) {
        self.miss(&step);
        let state = self.view.state();
        let Some(changes) = &step.changes else {
            let is_new = matches!(state, ViewState::Current);
            if matches!(state, ViewState::Current | ViewState::Stale) {
                self.view.fail(&ViewError::Waiting);
            }
            let report = is_new.then(|| report::<R>(Err(ViewError::Waiting)));
            return (InputChange::NOTHING, report);
        };
        let is_replaced = |(_, change): &(_, &InputChange)| matches!(change, InputChange::Replaced);
        let is_replaced = changes.iter().any(is_replaced);
        match state {
            ViewState::Ended => (InputChange::NOTHING, None),
            ViewState::Stale if !is_replaced => (InputChange::NOTHING, None),
            ViewState::Current if !is_replaced => {
                let rows = |(name, change): &(&str, &InputChange)| match change {
                    InputChange::Rows(rows) => {
                        let name = name.to_string();
                        rows.iter()
                            .map(|rows| (name.clone(), rows.clone()))
                            .collect()
                    }
                    InputChange::Replaced => Vec::new(),
                };
                let rows: Vec<_> = changes.iter().flat_map(rows).collect();
                let rows: Vec<_> = rows
                    .iter()
                    .map(|(name, rows)| (&**name, rows.clone()))
                    .collect();
                match self.view.apply(step.version, &rows) {
                    Ok((summary, changes)) => {
                        let report = (!summary.rows.is_empty()).then(|| report::<R>(Ok(summary)));
                        (InputChange::Rows(changes), report)
                    }
                    Err(error) => (InputChange::NOTHING, Some(report::<R>(Err(error)))),
                }
            }
            _ => {
                let query = self.view.query().clone();
                match self.build(query, &step) {
                    Ok(summary) => (InputChange::Replaced, Some(report::<R>(Ok(summary)))),
                    Err(error) => {
                        self.view.fail(&error);
                        (InputChange::NOTHING, Some(report::<R>(Err(error))))
                    }
                }
            }
        }
    }
}

type ViewReport<R> = Result<ChangeSummary<<R as crate::Row>::Key>, ViewError>;

fn report<R: ViewQuery>(result: ViewReport<R>) -> Box<dyn Any> {
    Box::new(result)
}

/// What an update has changed.
pub struct Report {
    version: Version,
    entries: BTreeMap<No, Box<dyn Any>>,
}

impl Report {
    pub fn version(&self) -> Version {
        self.version
    }

    /// `None` if nothing has arrived for it.
    pub fn source<S: LiveQuery>(&self, id: &SourceId<S>) -> Option<&SourceReport<S::Key>> {
        self.entries.get(&id.no)?.downcast_ref()
    }

    /// `None` if its rows are the same as before. After an error, too.
    pub fn view<R: ViewQuery>(&self, id: &ViewId<R>) -> Option<&ViewReport<R>> {
        self.entries.get(&id.no)?.downcast_ref()
    }
}

impl fmt::Debug for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Report")
            .field("version", &self.version)
            .field("changed", &self.entries.keys())
            .finish()
    }
}

/// Everything that belongs to one version. Nothing changes before [`finish`](Update::finish).
#[must_use = "nothing changes before `finish`"]
pub struct Update<'a> {
    set: &'a mut LocalViewSet,
    version: Version,
    bundles: HashMap<No, Bundle>,
    staged: Option<StageOverlay>,
}

impl fmt::Debug for Update<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Update")
            .field("version", &self.version)
            .field("bundles", &self.bundles.len())
            .finish_non_exhaustive()
    }
}

impl Update<'_> {
    /// What the store has sent for a live query. If there was something before in the same update,
    /// this replaces it.
    pub fn bundle<S: LiveQuery>(&mut self, id: &SourceId<S>, change: Change) -> &mut Self {
        let version = self.version;
        self.bundles.insert(id.no, Bundle { version, change });
        self
    }

    /// All changes that are staged now, instead of those before. An area that was committed must be
    /// left out together with the bundle that contains its changes, so that nothing jumps back.
    pub fn staged(&mut self, staged: StageOverlay) -> &mut Self {
        self.staged = Some(staged);
        self
    }

    /// Update the live queries, then each view after those that it reads.
    pub fn finish(self) -> Report {
        let Self {
            set,
            version,
            mut bundles,
            staged,
        } = self;
        set.version = version;
        let mut entries = BTreeMap::new();
        let mut changes = HashMap::new();
        for (&no, source) in &mut set.sources {
            let arrived = bundles.remove(&no);
            let is_new = arrived.is_some() || staged.is_some();
            let (change, report) = source.update(version, arrived, staged.as_ref());
            changes.insert(no, change);
            if is_new {
                entries.insert(no, report);
            }
        }
        if let Some(staged) = staged {
            set.staged = staged;
        }
        set.update_views(changes, &mut entries);
        Report { version, entries }
    }
}

impl LocalViewSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// The version of the last update.
    pub fn version(&self) -> Version {
        self.version
    }

    /// Add a live query. It waits for its first snapshot, and so do the views over it.
    pub fn add_source<S: LiveQuery>(&mut self, query: S) -> SourceId<S> {
        let mut source = ViewSource::new(query);
        // A failure shows with the next update.
        _ = ViewSource::update(&mut source, self.version, None, Some(&self.staged));
        let no = self.number();
        self.sources.insert(no, Box::new(source));
        SourceId {
            no,
            of: PhantomData,
        }
    }

    /// Add a view, with [`DEFAULT_MEMORY_BYTES`]. `inputs` has everything that its SQL names.
    ///
    /// It fails if the view cannot be computed. If something that it reads is not there yet, it
    /// [waits](ViewState::Waiting).
    pub fn add_view<R: ViewQuery + Clone>(
        &mut self,
        query: R,
        inputs: &[Input],
    ) -> Result<ViewId<R>, ViewError> {
        self.add_view_with(query, inputs, DEFAULT_MEMORY_BYTES)
    }

    /// The same with a limit for the memory of the view, from 1 MiB to 4 GiB.
    pub fn add_view_with<R: ViewQuery + Clone>(
        &mut self,
        query: R,
        inputs: &[Input],
        memory_bytes: usize,
    ) -> Result<ViewId<R>, ViewError> {
        let inputs = self.connect(R::INFO, inputs)?;
        let mut node = Node {
            view: LocalViewTable::new(query.clone(), memory_bytes)?,
            inputs,
            pending: None,
        };
        if self.are_ready(&node.inputs) {
            let rows = |inputs: &Inputs| self.rows_of(inputs);
            node.build(query, &self.whole(&rows))?;
        }
        let no = self.number();
        self.views.insert(no, Box::new(node));
        Ok(ViewId {
            no,
            of: PhantomData,
        })
    }

    /// Find the input for each name in the SQL.
    fn connect(&self, info: QueryInfo, inputs: &[Input]) -> Result<Inputs, ViewError> {
        let error = |text: String| Err(ViewError::Input(text));
        let mut found = Vec::new();
        for source in info.sources {
            let mut fitting = inputs.iter().filter_map(|input| {
                let info = self.info(input.0)?;
                (info.name.to_ascii_lowercase() == source.name).then_some((input.0, info))
            });
            let Some((no, input)) = fitting.next() else {
                return error(format!("{} needs '{}' as an input", info.name, source.name));
            };
            if fitting.next().is_some() {
                return error(format!("{} got '{}' twice", info.name, source.name));
            }
            if input.columns != source.columns {
                return error(format!(
                    "'{}' has other columns than the one that {} was written for",
                    source.name, info.name
                ));
            }
            found.push((source.name.to_owned(), no));
        }
        if found.len() != inputs.len() {
            return error(format!("{} got an input that it does not name", info.name));
        }
        Ok(found)
    }

    fn info(&self, no: No) -> Option<QueryInfo> {
        match self.sources.get(&no) {
            Some(source) => Some(source.info()),
            None => Some(self.views.get(&no)?.info()),
        }
    }

    fn number(&mut self) -> No {
        self.next += 1;
        self.next
    }

    fn are_ready(&self, inputs: &Inputs) -> bool {
        inputs.iter().all(|(_, no)| self.is_ready(*no))
    }

    fn is_ready(&self, no: No) -> bool {
        match self.sources.get(&no) {
            Some(source) => source.is_ready(),
            None => self.views.get(&no).is_some_and(|view| view.is_ready()),
        }
    }

    fn rows_of(&self, inputs: &Inputs) -> Result<InputRows, ViewError> {
        let rows = |(name, no): &(String, No)| {
            let rows = match self.sources.get(no) {
                Some(source) => source.rows(),
                None => self
                    .views
                    .get(no)
                    .map_or(Err(ViewError::Waiting), |view| view.rows()),
            };
            Ok((name.clone(), rows?))
        };
        inputs.iter().map(rows).collect()
    }

    /// A step for a view that reads everything again.
    fn whole<'a>(&self, rows: &'a dyn Fn(&Inputs) -> Result<InputRows, ViewError>) -> Step<'a> {
        Step {
            version: self.version,
            changes: Some(Vec::new()),
            rows,
        }
    }

    /// Update all views after those that they read. `changes` has everything that is new already.
    fn update_views(
        &mut self,
        mut changes: HashMap<No, InputChange>,
        entries: &mut BTreeMap<No, Box<dyn Any>>,
    ) {
        let all: Vec<_> = self.views.keys().copied().collect();
        for no in all {
            if changes.contains_key(&no) {
                continue;
            }
            // Taken out, because it reads the others.
            let Some(mut view) = self.views.remove(&no) else {
                continue;
            };
            let ready = self.are_ready(view.inputs());
            let inputs = view.inputs().clone();
            let of_inputs = inputs.iter().filter_map(|(name, no)| {
                let change = changes.get(no)?;
                Some((name.as_str(), change))
            });
            let step = Step {
                version: self.version,
                changes: ready.then(|| of_inputs.collect()),
                rows: &|inputs| self.rows_of(inputs),
            };
            let (change, report) = view.update(step);
            changes.insert(no, change);
            if let Some(report) = report {
                entries.insert(no, report);
            }
            self.views.insert(no, view);
        }
    }

    /// Update views after a new state of this one.
    fn after(&mut self, no: No, own: Box<dyn Any>) -> Report {
        let mut entries = BTreeMap::from([(no, own)]);
        let before = self
            .sources
            .keys()
            .chain(self.views.range(..no).map(|(no, _)| no));
        let mut changes: HashMap<_, _> = before.map(|no| (*no, InputChange::NOTHING)).collect();
        changes.insert(no, InputChange::Replaced);
        self.update_views(changes, &mut entries);
        Report {
            version: self.version,
            entries,
        }
    }

    /// Begin to move everything to a version, or to change what is staged at the
    /// [present one](LocalViewSet::version).
    ///
    /// It fails for an older version.
    pub fn update(&mut self, version: Version) -> Result<Update<'_>, BundleError> {
        if version < self.version {
            return Err(BundleError::OldVersion {
                shown: self.version,
                got: version,
            });
        }
        Ok(Update {
            set: self,
            version,
            bundles: HashMap::new(),
            staged: None,
        })
    }

    /// # Panics
    ///
    /// If the source is from another set.
    #[track_caller]
    pub fn source<S: LiveQuery>(&self, id: &SourceId<S>) -> &ViewSource<S> {
        let source = self.sources.get(&id.no);
        let source = source.and_then(|source| source.as_any().downcast_ref());
        source.expect("the source belongs to another set")
    }

    #[track_caller]
    fn source_mut<S: LiveQuery>(&mut self, id: &SourceId<S>) -> &mut ViewSource<S> {
        let source = self.sources.get_mut(&id.no);
        let source = source.and_then(|source| source.as_any_mut().downcast_mut());
        source.expect("the source belongs to another set")
    }

    /// # Panics
    ///
    /// If the view is from another set.
    #[track_caller]
    pub fn view<R: ViewQuery + Clone>(&self, id: &ViewId<R>) -> &LocalViewTable<R> {
        let view = self.views.get(&id.no);
        let node = view.and_then(|view| view.as_any().downcast_ref::<Node<R>>());
        &node.expect("the view belongs to another set").view
    }

    #[track_caller]
    fn node<R: ViewQuery + Clone>(&mut self, id: &ViewId<R>) -> &mut Node<R> {
        let view = self.views.get_mut(&id.no);
        let node = view.and_then(|view| view.as_any_mut().downcast_mut());
        node.expect("the view belongs to another set")
    }

    /// The batches that a live query does not use anymore, for the next `Take`.
    pub fn take_released<S: LiveQuery>(&mut self, id: &SourceId<S>) -> Vec<crate::BatchId> {
        self.source_mut(id).table_mut().take_released()
    }

    /// Give a live query other parameters. It loses its rows and waits for a snapshot, and the views
    /// over it keep theirs until then.
    pub fn change_source<S: LiveQuery>(&mut self, id: &SourceId<S>, query: S) -> Report {
        let version = self.version;
        self.source_mut(id).set_query(query);
        let staged = self.staged.clone();
        let mut update = Update {
            set: self,
            version,
            bundles: HashMap::new(),
            staged: Some(staged),
        };
        update.bundle(id, Change::Reset);
        update.finish()
    }

    /// Remove a live query. If a view still reads it, nothing happens, and the ID comes back.
    pub fn remove_source<S: LiveQuery>(&mut self, id: SourceId<S>) -> Result<(), SourceId<S>> {
        if self.is_read(id.no) {
            return Err(id);
        }
        self.sources.remove(&id.no);
        Ok(())
    }

    /// Remove a view. If another one still reads it, nothing happens, and the ID comes back.
    pub fn remove_view<R: ViewQuery>(&mut self, id: ViewId<R>) -> Result<(), ViewId<R>> {
        if self.is_read(id.no) {
            return Err(id);
        }
        self.views.remove(&id.no);
        Ok(())
    }

    fn is_read(&self, no: No) -> bool {
        let mut inputs = self.views.values().flat_map(|view| view.inputs());
        inputs.any(|(_, input)| *input == no)
    }

    /// Compute a view from all rows again, for example after an error. The views that read it follow.
    ///
    /// If that fails, it stays as it was.
    pub fn rebuild<R: ViewQuery + Clone>(&mut self, id: &ViewId<R>) -> Result<Report, ViewError> {
        let query = self.view(id).query().clone();
        if self.view(id).state() == ViewState::Ended {
            return Err(ViewError::Ended);
        }
        self.build(id, query)
    }

    /// Give a view other parameters. That computes it from all rows again, and the views that read it
    /// follow.
    ///
    /// If that fails, it keeps its parameters and rows. A view that waits for its rows gets the
    /// parameters, and uses them then.
    pub fn set_params<R: ViewQuery + Clone>(
        &mut self,
        id: &ViewId<R>,
        query: R,
    ) -> Result<Report, ViewError> {
        // What was asked for before is not wanted anymore.
        self.cancel_params(id);
        if self.keep_for_later(id, &query) {
            return Ok(Report {
                version: self.version,
                entries: BTreeMap::new(),
            });
        }
        self.build(id, query)
    }

    /// Whether the view only gets the parameters now, because there are no rows to compute it from.
    fn keep_for_later<R: ViewQuery + Clone>(&mut self, id: &ViewId<R>, query: &R) -> bool {
        let is_waiting = self.view(id).state() == ViewState::Waiting;
        if is_waiting {
            self.node(id).view.set_query(query.clone());
        }
        is_waiting
    }

    fn build<R: ViewQuery + Clone>(
        &mut self,
        id: &ViewId<R>,
        query: R,
    ) -> Result<Report, ViewError> {
        let inputs = self.node(id).inputs.clone();
        if !self.are_ready(&inputs) {
            return Err(ViewError::Waiting);
        }
        let rows = self.rows_of(&inputs)?;
        let version = self.version;
        let view = &mut self.node(id).view;
        match view.build(query, version, &rows) {
            Ok(built) => {
                let summary = view.show(built);
                Ok(self.after(id.no, report::<R>(Ok(summary))))
            }
            Err(error) => {
                // One with a wrong key will not work the next time either.
                if view.state() == ViewState::Stale {
                    view.fail(&error);
                }
                Err(error)
            }
        }
    }

    /// The same as [`set_params`](LocalViewSet::set_params) on a second thread, for a view that takes
    /// longer than a frame. Until [`finish_params`](LocalViewSet::finish_params) shows the result, the
    /// view follows all changes with its present parameters.
    ///
    /// Other parameters for the same view cancel this. The worker calls `ready` when it is done, also
    /// after an error.
    pub fn prepare_params<R: ViewQuery + Clone + Send>(
        &mut self,
        id: &ViewId<R>,
        query: R,
        worker: &Worker,
        ready: impl FnOnce() + Send + 'static,
    ) -> Result<(), ViewError> {
        self.cancel_params(id);
        if self.keep_for_later(id, &query) {
            ready();
            return Ok(());
        }
        let node = self.node(id);
        let (inputs, memory_bytes) = (node.inputs.clone(), node.view.memory_bytes());
        if !self.are_ready(&inputs) {
            return Err(ViewError::Waiting);
        }
        let rows = self.rows_of(&inputs)?;
        let version = self.version;
        let cancel = Cancel::default();
        let limits = LocalLimits::memory(memory_bytes).with_cancel(Arc::clone(&cancel));
        let (sender, result) = channel();
        worker.run(move || {
            let built = || {
                let bound = R::INFO.bind()?;
                Built::new(query, &bound, limits, version, &rows)
            };
            // Nobody waits for it anymore if this fails.
            _ = sender.send(built());
            ready();
        });
        self.node(id).pending = Some(Pending {
            result,
            cancel,
            missed: Vec::new(),
            outdated: false,
        });
        Ok(())
    }

    /// Show the view with the parameters from [`prepare_params`](LocalViewSet::prepare_params), at
    /// the present version. `None` if they are not ready yet, or there are none.
    ///
    /// After an error, the view keeps its parameters and rows. [`ViewError::Outdated`] means that the
    /// rows were replaced meanwhile, so it has to be prepared again.
    pub fn finish_params<R: ViewQuery + Clone + Send>(
        &mut self,
        id: &ViewId<R>,
    ) -> Option<Result<Report, ViewError>> {
        let node = self.node(id);
        let pending = node.pending.as_ref()?;
        let built = match pending.result.try_recv() {
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(ViewError::Worker),
            Ok(built) => built,
        };
        let mut pending = node.pending.take()?;
        if pending.outdated {
            return Some(Err(ViewError::Outdated));
        }
        let shown = built.and_then(|mut built| {
            // The view goes on with its flag, so nobody may set it anymore.
            pending.cancel = Cancel::default();
            for (version, changes) in std::mem::take(&mut pending.missed) {
                let changes: Vec<_> = changes
                    .iter()
                    .map(|(name, rows)| (&**name, rows.clone()))
                    .collect();
                built.apply(version, &changes)?;
            }
            Ok(node.view.show(built))
        });
        Some(shown.map(|summary| self.after(id.no, report::<R>(Ok(summary)))))
    }

    /// Forget the parameters from [`prepare_params`](LocalViewSet::prepare_params). The worker stops
    /// within a few milliseconds.
    pub fn cancel_params<R: ViewQuery + Clone>(&mut self, id: &ViewId<R>) {
        self.node(id).pending = None;
    }
}

impl fmt::Debug for LocalViewSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalViewSet")
            .field("version", &self.version)
            .field("sources", &self.sources.len())
            .field("views", &self.views.len())
            .finish_non_exhaustive()
    }
}
