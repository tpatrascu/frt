//! A pane: elements that show the rows of live queries, and start commands.

use std::time::Duration;

use frt_app::private::Value;
use frt_app::{BatchId, Bundle, LiveKey, LiveQueries, LiveQuery, QueryInfo, StoreError, Taken};
use frt_ui::{
    BindingTable, CpuLayerRenderer, FrameDriver, FrameSource, GroupBundle, GroupBundlePart,
    HostConfig, KeyedList, KeyedListConfig, LiveQueryId, MasonryHost, RawWidget, RootWidget,
    RowSlotBuilder, TakeOutcome, ToRowKeyId,
};

use crate::Action;

pub(crate) type Build = Box<dyn Fn(&mut Cx) -> (RootWidget, BindingTable<Action>)>;

type Register = Box<dyn FnOnce(&mut FrameDriver<Action>)>;

/// What a pane knows while it describes its elements.
pub struct Cx {
    /// The space whose rows it shows.
    pub space: u64,
    /// The person at this device.
    pub me: u64,
    live: Vec<Live>,
    register: Vec<Register>,
}

/// A query that a pane follows.
#[derive(Debug, Clone, PartialEq)]
pub struct Live {
    pub id: LiveQueryId,
    pub query: QueryInfo,
    pub params: Vec<Value>,
}

impl Cx {
    fn follow<Q: LiveQuery>(&mut self, query: &Q) -> LiveQueryId {
        // A pane has a handful of them.
        let id = LiveQueryId(self.live.len() as u32);
        self.live.push(Live {
            id,
            query: Q::INFO,
            params: query.values(),
        });
        id
    }

    /// Follow a query, for elements that show something of it. See [`Binding`](frt_ui::Binding).
    pub fn live<Q: LiveQuery>(&mut self, query: &Q) -> LiveQueryId
    where
        Q::Key: ToRowKeyId,
    {
        let id = self.follow(query);
        self.register
            .push(Box::new(move |driver| driver.register_table::<Q>(id)));
        id
    }

    /// A list with a row for each row of the query. Only those on the screen have elements.
    pub fn list<Q: LiveQuery>(
        &mut self,
        query: &Q,
        config: KeyedListConfig,
        row: impl Fn(&mut RowSlotBuilder<Q, Action>) + 'static,
    ) -> RawWidget
    where
        Q::Key: ToRowKeyId,
    {
        let (list, widget) = KeyedList::new(self.follow(query), config, row);
        self.register
            .push(Box::new(move |driver| driver.register_list(list)));
        RawWidget(widget)
    }
}

/// A pane that is ready for a window.
pub struct Pane {
    root: RootWidget,
    bindings: BindingTable<Action>,
    cx: Cx,
}

impl Pane {
    pub(crate) fn build(build: &Build, space: u64, me: u64) -> Self {
        let mut cx = Cx {
            space,
            me,
            live: Vec::new(),
            register: Vec::new(),
        };
        let (root, bindings) = build(&mut cx);
        Self { root, bindings, cx }
    }

    /// The queries whose rows it shows.
    pub fn live(&self) -> &[Live] {
        &self.cx.live
    }

    /// Follow its queries, for [`FrameDriver::on_frame`].
    pub fn follow(&self, mut queries: LiveQueries) -> Result<PaneRows, StoreError> {
        let keys = self.live().iter().map(|live| {
            let key = queries.add_values(&live.query, live.params.clone())?;
            Ok((key, live.id))
        });
        Ok(PaneRows {
            keys: keys.collect::<Result<_, StoreError>>()?,
            queries,
        })
    }

    /// Lay it out for a window. The driver takes the rows, and draws.
    pub fn into_driver(
        self,
        config: HostConfig,
        renderer: CpuLayerRenderer,
    ) -> FrameDriver<Action> {
        let host = MasonryHost::new(self.root, config);
        let mut driver = FrameDriver::new(host, self.bindings, renderer);
        for register in self.cx.register {
            register(&mut driver);
        }
        driver
    }
}

/// The rows of a pane. Each frame takes what has changed since the last one, and never waits for the
/// store longer than its budget.
#[derive(Debug)]
pub struct PaneRows {
    queries: LiveQueries,
    keys: Vec<(LiveKey, LiveQueryId)>,
}

impl PaneRows {
    fn id(&self, key: LiveKey) -> Option<LiveQueryId> {
        let mut keys = self.keys.iter();
        keys.find(|(known, _)| *known == key).map(|(_, id)| *id)
    }

    /// Whether a frame would show something new.
    pub(crate) fn has_news(&mut self) -> bool {
        self.queries.has_news()
    }

    /// Queries that show nothing new anymore, and why. The pane tells the user.
    pub fn take_ended(&mut self) -> Vec<(LiveQueryId, StoreError)> {
        let ended = self.queries.take_ended();
        let ended = ended.into_iter();
        ended
            .filter_map(|ended| Some((self.id(ended.key)?, ended.why)))
            .collect()
    }
}

impl FrameSource for PaneRows {
    fn take(&mut self, released: &[BatchId], deadline: Duration) -> TakeOutcome {
        let bundle = match self.queries.take(released, deadline) {
            Taken::Nothing => return TakeOutcome::NoChanges,
            Taken::Later => return TakeOutcome::TimedOut,
            Taken::Bundle(bundle) => bundle,
        };
        let version = bundle.version;
        let parts = bundle.parts.into_iter().filter_map(|part| {
            let change = part.change;
            Some(GroupBundlePart {
                query_id: self.id(part.key)?,
                bundle: Bundle { version, change },
            })
        });
        TakeOutcome::Ready(GroupBundle {
            version,
            parts: parts.collect(),
        })
    }
}
