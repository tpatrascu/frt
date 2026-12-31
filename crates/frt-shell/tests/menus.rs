//! Menus of the toolkit: they leave the pane as popups of the UI service, and work in it if they get
//! none.

mod setup;

use std::thread;
use std::time::{Duration, Instant};

use frt_shell::layout::Rect as PlaceIn;
use frt_ui::{
    BACKGROUND_COLOR, Button, CoalescingFrameSource, Column, CpuLayerRenderer, FrameDriver,
    HostConfig, Label, MasonryHost, RemotePane, Selector, build_ui,
};
use masonry_core::accesskit::{Action, ActionRequest, TreeId};
use masonry_core::core::WidgetId;
use masonry_core::kurbo::{Point, Rect};
use setup::compositor::Desktop;
use setup::compositor::writer::KEY_ESCAPE;
use setup::{Setup, TestPane, places};

const SIZE: (i32, i32) = (700, 500);
const LONG: Duration = Duration::from_secs(10);
/// Our frame around a popup.
const FRAME: f64 = 2.0;

struct App {
    setup: Setup,
    _raw: TestPane,
    pane: RemotePane<usize>,
    source: CoalescingFrameSource,
    chosen: Vec<usize>,
}

fn content() -> PlaceIn {
    places(SIZE).panes[0].content
}

/// A button is chosen as 100.
fn driver(options: usize) -> FrameDriver<usize> {
    let options = (0..options).map(|number| format!("Option {number}"));
    let root = Column::<usize>::new()
        .child(Label::new("Sorted by"))
        .child(Selector::new(options).on_select(|chosen| chosen))
        .child(Button::new("Below the menu").on_click(|| 100));
    let (root, bindings) = build_ui(root);
    let font = std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf");
    let config = HostConfig::new(1, 1, font.into_iter().collect::<Vec<_>>());
    let renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    FrameDriver::new(MasonryHost::new(root, config), bindings, renderer)
}

impl App {
    /// A window with one pane, which has the keyboard.
    fn new(options: usize) -> Self {
        let mut setup = Setup::new(Desktop::with_size(SIZE));
        let raw = setup.pane("Menus");
        let pane = RemotePane::new(driver(options), raw.channel.clone());
        setup
            .desktop
            .until("a keyboard is wanted", |it| it.writer.keyboard.is_some());
        setup.desktop.desktop().plug_in("us");
        let mut app = Self {
            setup,
            _raw: raw,
            pane,
            source: CoalescingFrameSource::new(),
            chosen: Vec::new(),
        };
        app.until("nothing is drawn", |app| {
            app.pane.driver().last_frame_no().is_some()
        });
        app.setup.desktop.desktop().give_keys(1);
        app
    }

    #[track_caller]
    fn until(&mut self, what: &str, mut is_done: impl FnMut(&Self) -> bool) {
        let end = Instant::now() + LONG;
        loop {
            self.turn();
            if is_done(self) {
                return;
            }
            assert!(Instant::now() < end, "{what}");
            thread::sleep(Duration::from_micros(300));
        }
    }

    fn turn(&mut self) {
        self.pane.turn(&mut self.source).unwrap();
        self.chosen.extend(self.pane.take_commands());
    }

    fn turns(&mut self, time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            self.turn();
            thread::sleep(Duration::from_micros(300));
        }
    }

    /// An element of the page, or one of a menu, from the corner of the pane.
    fn area(&self, element: WidgetId) -> Rect {
        self.pane
            .driver()
            .host()
            .widget_window_rect(element)
            .unwrap()
    }

    /// The children of the column: the label, the selector and the button.
    fn element(&self, number: usize) -> Rect {
        let host = self.pane.driver().host();
        let root = host.get_widget(host.content_root_id()).unwrap();
        self.area(root.children()[number].id())
    }

    fn menu(&self) -> Option<Rect> {
        let overlay = self.pane.driver().host().overlays().last()?;
        Some(self.area(overlay.root))
    }

    /// The middle of an option, from the corner of the menu.
    fn option(&self, number: usize) -> Point {
        let host = self.pane.driver().host();
        let root = host
            .get_widget(host.overlays().last().unwrap().root)
            .unwrap();
        let option = self.area(root.children()[number].id());
        option.center() - self.menu().unwrap().origin().to_vec2()
    }

    fn click(&self, at: Point) {
        let content = content();
        let place = (f64::from(content.x) + at.x, f64::from(content.y) + at.y);
        self.setup.desktop.desktop().click(1, place);
    }

    /// Returns the number of the window of the menu.
    #[track_caller]
    fn open(&mut self) -> usize {
        self.click(self.element(1).center());
        self.until("the menu has no window", |app| {
            let desktop = app.setup.desktop.desktop();
            let popups = desktop.popups();
            popups
                .last()
                .is_some_and(|it| desktop.last(*it).is_some_and(|it| it.parts.len() > 2))
        });
        *self.setup.desktop.desktop().popups().last().unwrap()
    }

    /// The user has done nothing, so the UI service opens no window.
    #[track_caller]
    fn open_without_the_user(&mut self) {
        let host = self.pane.driver_mut().host_mut();
        let root = host.content_root_id();
        let id = host.get_widget(root).unwrap().children()[1].id();
        host.handle_access_event(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: id.into(),
            data: None,
        });
        self.until("it does not open", |app| app.menu().is_some());
    }

    #[track_caller]
    fn until_closed(&mut self) {
        self.until("the menu stays", |app| {
            app.menu().is_none() && app.setup.desktop.desktop().popups().is_empty()
        });
        // Everything about it has been given back, also in the UI service.
        self.turns(Duration::from_millis(50));
    }
}

#[test]
fn a_menu_leaves_its_pane_and_says_what_was_chosen() {
    let mut app = App::new(4);
    let window = app.open();
    let (menu, selector) = (app.menu().unwrap(), app.element(1));
    let desktop = app.setup.desktop.desktop();
    let popup = desktop.popup(window).unwrap().clone();
    // It hangs from the selector, with our frame.
    let content = content();
    assert_eq!(popup.parent, 1);
    assert_eq!(popup.place[0], content.x + selector.x0 as i32);
    assert_eq!(popup.place[1], content.y + selector.y1.ceil() as i32);
    assert_eq!(popup.place[2], menu.width().ceil() as i32 + 4);
    assert_eq!(popup.place[3], menu.height().ceil() as i32 + 4);
    drop(desktop);
    // The pane itself shows one layer, as before.
    let layers = app.pane.driver().compositor().total_pixel_buffer_bytes();
    assert!(layers > 0);

    let at = app.option(2);
    let place = (at.x + FRAME, at.y + FRAME);
    app.setup.desktop.desktop().click(window, place);
    app.until("nobody hears it", |app| !app.chosen.is_empty());
    assert_eq!(app.chosen, [2]);
    app.until_closed();

    // The same again. Eight popups at most may exist, and none is left behind.
    for turn in 0..10 {
        let window = app.open();
        let at = app.option(turn % 4);
        app.setup
            .desktop
            .desktop()
            .click(window, (at.x + FRAME, at.y + FRAME));
        app.until_closed();
    }
    assert_eq!(app.chosen[1..], [0, 1, 2, 3, 0, 1, 2, 3, 0, 1]);
    app.setup.no_mistakes();
}

#[test]
fn a_menu_closes_without_a_choice() {
    let mut app = App::new(4);
    // The click on the button only closes the menu. The next one is for the button.
    app.open();
    let button = app.element(2).center();
    app.click(button);
    app.until_closed();
    assert_eq!(app.chosen, []);
    app.click(button);
    app.until("the button does nothing", |app| app.chosen == [100]);

    app.open();
    app.setup.desktop.desktop().strike(KEY_ESCAPE);
    app.until_closed();

    app.open();
    app.setup.desktop.desktop().take_keys();
    app.until_closed();
    app.setup.desktop.desktop().give_keys(1);

    // The selector knows each time that its menu is gone.
    app.open();
    assert_eq!(app.chosen, [100]);
    app.setup.no_mistakes();
}

#[test]
fn the_pane_behind_a_menu_does_not_know_where_it_is() {
    let mut app = App::new(4);
    let window = app.open();
    let (menu, option) = (app.menu().unwrap(), app.option(1));
    let is_hovered = |app: &App| {
        let host = app.pane.driver().host();
        let root = host.overlays().last().unwrap().root;
        let options = host.get_widget(root).unwrap().children();
        options[1].ctx().has_hovered()
    };
    // For the toolkit the option is here, but the user sees it in another window.
    let content = content();
    let at = menu.origin() + option.to_vec2();
    let place = (f64::from(content.x) + at.x, f64::from(content.y) + at.y);
    for step in 0..20 {
        let place = (place.0 + f64::from(step % 2), place.1);
        app.setup.desktop.desktop().point(1, place);
        app.turns(Duration::from_millis(5));
        assert!(!is_hovered(&app));
    }
    let place = (option.x + FRAME, option.y + FRAME);
    app.setup.desktop.desktop().point(window, place);
    app.until("the menu hears nothing", is_hovered);
    app.setup.no_mistakes();
}

#[test]
fn a_menu_that_is_too_long_can_be_moved() {
    let mut app = App::new(60);
    let window = app.open();
    let menu = app.menu().unwrap();
    let popup = app.setup.desktop.desktop().popup(window).unwrap().clone();
    let height = f64::from(popup.place[3]) - 2.0 * FRAME;
    assert_eq!(popup.place[3], content().height + 4);
    assert!(menu.height() > height * 1.5);

    // To its end.
    app.setup.desktop.desktop().point(window, (20.0, 50.0));
    for _ in 0..100 {
        app.setup.desktop.desktop().wheel(60.0);
    }
    app.turns(Duration::from_millis(500));
    let last = app.option(59);
    let from_end = menu.height() - last.y;
    let place = (last.x + FRAME, height - from_end + FRAME);
    app.setup.desktop.desktop().click(window, place);
    app.until("nobody hears it", |app| !app.chosen.is_empty());
    assert_eq!(app.chosen, [59]);
    app.until_closed();
    app.setup.no_mistakes();
}

#[test]
fn a_menu_without_a_popup_works_in_the_pane() {
    let mut app = App::new(4);
    let selector = app.element(1);
    app.open_without_the_user();
    // Nobody but the pane itself closes it when the keyboard is somewhere else.
    app.setup.desktop.desktop().take_keys();
    app.until_closed();
    app.setup.desktop.desktop().give_keys(1);
    app.open_without_the_user();
    app.turns(Duration::from_millis(50));
    assert!(app.setup.desktop.desktop().popups().is_empty());
    let menu = app.menu().unwrap();
    assert_eq!((menu.x0, menu.y0), (selector.x0, selector.y1));

    // The button is behind this option.
    let at = app.option(1) + menu.origin().to_vec2();
    app.click(at);
    app.until("nobody hears it", |app| !app.chosen.is_empty());
    assert_eq!(app.chosen, [1]);
    app.until_closed();
    app.setup.no_mistakes();
}
