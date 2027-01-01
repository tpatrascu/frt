//! Phase A exit checks: IME preedit/cancel/commit workarounds, cursor geometry, and
//! pixel-for-pixel dirty-rect rasterization.

use std::path::Path;

use frt_ui::{
    CpuLayerRenderer, DirtyRectTracker, HostConfig, HostSignal, LayerBuffer, MasonryHost,
    rasterize_root_layer,
};
use masonry::theme::BACKGROUND_COLOR;
use masonry::widgets::{Flex, Label, TextAction, TextArea, TextInput};
use masonry_core::core::{Ime, NewWidget, StyleProperty, TextEvent, Widget, WidgetId, WidgetTag};
use masonry_core::kurbo::Affine;
use masonry_core::layout::AsUnit;
use masonry_core::properties::Padding;

fn load_test_fonts() -> Vec<Vec<u8>> {
    let candidates = [
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
        "/usr/share/fonts/opentype/unifont/unifont.otf",
        "/usr/share/fonts/opentype/unifont/unifont_jp.otf",
    ];
    let mut fonts = Vec::new();
    for path in candidates {
        if Path::new(path).is_file()
            && let Ok(bytes) = std::fs::read(path)
        {
            fonts.push(bytes);
        }
    }
    assert!(
        !fonts.is_empty(),
        "expected at least one test font file under /usr/share/fonts"
    );
    fonts
}

fn make_text_host(initial: &str) -> (MasonryHost, WidgetId) {
    let input = TextInput::new(initial);
    let area_id = input.area_pod().id();
    let root = Flex::column()
        .with_fixed(NewWidget::new(input))
        .prepare()
        .with_props(Padding::all(12.px()));
    let config = HostConfig::new(640, 240, load_test_fonts());
    let mut host = MasonryHost::new(root, config);
    // Initial focus + redraw to settle layout and IME state.
    assert!(host.focus_on(Some(area_id)));
    let _ = host.redraw_if_needed();
    let _ = host.take_signals();
    (host, area_id)
}

fn read_text(host: &MasonryHost, area_id: WidgetId) -> String {
    let widget = host.get_widget(area_id).expect("text area exists");
    let area = widget
        .downcast::<TextArea<true>>()
        .expect("widget is TextArea<true>");
    area.text().to_string()
}

fn changed_actions(signals: &[HostSignal]) -> Vec<String> {
    signals
        .iter()
        .filter_map(|sig| match sig {
            HostSignal::Action { action, .. } => match action.downcast_ref::<TextAction>() {
                Some(TextAction::Changed(text)) => Some(text.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[test]
fn ime_cjk_preedit_update_commit_preserves_full_text_and_suppresses_preedit_changed() {
    let (mut host, area_id) = make_text_host("");

    // Start IME session + first preedit.
    host.handle_text_event(TextEvent::Ime(Ime::Enabled));
    host.handle_text_event(TextEvent::Ime(Ime::Preedit(
        "にほ".to_string(),
        Some((0, 6)),
    )));
    assert!(host.is_ime_composing());
    let preedit_signals = host.take_signals();
    assert!(
        changed_actions(&preedit_signals).is_empty(),
        "preedit must not emit TextAction::Changed, got: {:?}",
        changed_actions(&preedit_signals)
    );

    // Update preedit to a longer CJK string.
    host.handle_text_event(TextEvent::Ime(Ime::Preedit(
        "にほんご".to_string(),
        Some((0, 12)),
    )));
    assert!(host.is_ime_composing());
    let update_signals = host.take_signals();
    assert!(
        changed_actions(&update_signals).is_empty(),
        "preedit update must not emit TextAction::Changed"
    );

    // Commit multi-script string (CJK + accented Latin + emoji) directly while composing.
    // Without the D4 workaround, Masonry 0.5 drops the first 6 bytes ("日本" -> " café 🎉").
    let target = "日本 café 🎉";
    host.handle_text_event(TextEvent::Ime(Ime::Commit(target.to_string())));
    assert!(!host.is_ime_composing());
    let commit_signals = host.take_signals();
    assert_eq!(changed_actions(&commit_signals), vec![target.to_string()]);
    assert_eq!(read_text(&host, area_id), target);
}

#[test]
fn ime_preedit_cancel_via_empty_preedit_and_disabled() {
    let (mut host, area_id) = make_text_host("keep");
    host.edit_widget(area_id, |mut w| {
        let mut area = w.downcast::<TextArea<true>>();
        TextArea::select_byte_range(&mut area, 4, 4);
    });
    let _ = host.take_signals();

    // Cancel via Preedit("", None).
    host.handle_text_event(TextEvent::Ime(Ime::Enabled));
    host.handle_text_event(TextEvent::Ime(Ime::Preedit(
        "かな".to_string(),
        Some((0, 6)),
    )));
    assert!(host.is_ime_composing());
    host.handle_text_event(TextEvent::Ime(Ime::Preedit(String::new(), None)));
    assert!(!host.is_ime_composing());
    let sigs = host.take_signals();
    assert!(changed_actions(&sigs).is_empty());
    assert_eq!(read_text(&host, area_id), "keep");

    // Cancel via Ime::Disabled.
    host.handle_text_event(TextEvent::Ime(Ime::Preedit(
        "テスト".to_string(),
        Some((0, 9)),
    )));
    assert!(host.is_ime_composing());
    host.handle_text_event(TextEvent::Ime(Ime::Disabled));
    assert!(!host.is_ime_composing());
    let sigs = host.take_signals();
    assert!(changed_actions(&sigs).is_empty());
    assert_eq!(read_text(&host, area_id), "keep");
}

#[test]
fn ime_insert_middle_and_replace_selection_and_dead_key_accents() {
    let (mut host, area_id) = make_text_host("hello world");

    // 1. Insert into the middle ("hello " | "world").
    host.edit_widget(area_id, |mut w| {
        let mut area = w.downcast::<TextArea<true>>();
        TextArea::select_byte_range(&mut area, 6, 6);
    });
    let _ = host.take_signals();

    host.handle_text_event(TextEvent::Ime(Ime::Enabled));
    host.handle_text_event(TextEvent::Ime(Ime::Preedit(
        "せかい".to_string(),
        Some((0, 9)),
    )));
    assert!(changed_actions(&host.take_signals()).is_empty());
    host.handle_text_event(TextEvent::Ime(Ime::Commit("世界 ".to_string())));
    let sigs = host.take_signals();
    assert_eq!(changed_actions(&sigs), vec!["hello 世界 world".to_string()]);
    assert_eq!(read_text(&host, area_id), "hello 世界 world");

    // 2. Replace a selection ("world" -> "café").
    host.edit_widget(area_id, |mut w| {
        let mut area = w.downcast::<TextArea<true>>();
        TextArea::select_text(&mut area, "world");
    });
    let _ = host.take_signals();

    // Dead-key accent composition: preedit "´" then commit "é".
    host.handle_text_event(TextEvent::Ime(Ime::Preedit(
        "caf´".to_string(),
        Some((3, 5)),
    )));
    assert!(changed_actions(&host.take_signals()).is_empty());
    host.handle_text_event(TextEvent::Ime(Ime::Commit("café".to_string())));
    let sigs = host.take_signals();
    assert_eq!(changed_actions(&sigs), vec!["hello 世界 café".to_string()]);
    assert_eq!(read_text(&host, area_id), "hello 世界 café");

    // 3. Another dead-key accent at the end ("^" -> "ô").
    host.handle_text_event(TextEvent::Ime(Ime::Preedit("^".to_string(), Some((0, 1)))));
    assert!(changed_actions(&host.take_signals()).is_empty());
    host.handle_text_event(TextEvent::Ime(Ime::Commit("ô".to_string())));
    let sigs = host.take_signals();
    assert_eq!(changed_actions(&sigs), vec!["hello 世界 caféô".to_string()]);
    assert_eq!(read_text(&host, area_id), "hello 世界 caféô");
}

#[test]
fn ime_lifecycle_signals_start_moved_end() {
    let input = TextInput::new("");
    let area_id = input.area_pod().id();
    let root = Flex::column()
        .with_fixed(NewWidget::new(input))
        .prepare()
        .with_props(Padding::all(12.px()));
    let mut host = MasonryHost::new(root, HostConfig::new(640, 240, load_test_fonts()));
    let _ = host.take_signals();

    // Focusing an editable TextArea emits StartIme and an initial ImeMoved geometry.
    assert!(host.focus_on(Some(area_id)));
    let focus_signals = host.take_signals();
    assert!(
        focus_signals
            .iter()
            .any(|s| matches!(s, HostSignal::StartIme)),
        "focusing TextArea should emit StartIme, got: {focus_signals:?}"
    );
    let initial_area = focus_signals
        .iter()
        .find_map(|s| match s {
            HostSignal::ImeMoved { position, size } => Some((*position, *size)),
            _ => None,
        })
        .expect("focusing TextArea should emit initial ImeMoved");
    assert!(initial_area.1.height > 0.0);

    // Committing text moves the IME cursor area further to the right.
    host.handle_text_event(TextEvent::Ime(Ime::Enabled));
    host.handle_text_event(TextEvent::Ime(Ime::Preedit(
        "にほん".to_string(),
        Some((0, 9)),
    )));
    host.handle_text_event(TextEvent::Ime(Ime::Commit("日本語テスト".to_string())));
    let after_signals = host.take_signals();
    let moved_area = after_signals
        .iter()
        .rev()
        .find_map(|s| match s {
            HostSignal::ImeMoved { position, size } => Some((*position, *size)),
            _ => None,
        })
        .or_else(|| host.last_ime_area())
        .expect("ImeMoved geometry should be reported");
    assert!(
        moved_area.0.x > initial_area.0.x,
        "expected IME cursor x to advance after commit: initial={initial_area:?}, after={moved_area:?}"
    );

    // Clearing focus ends the IME session.
    assert!(host.focus_on(None));
    let blur_signals = host.take_signals();
    assert!(
        blur_signals.iter().any(|s| matches!(s, HostSignal::EndIme)),
        "blurring TextArea should emit EndIme, got: {blur_signals:?}"
    );
}

#[test]
fn dirty_rect_redraw_matches_full_redraw_pixel_for_pixel() {
    let tag_top = WidgetTag::<Label>::unique();
    let tag_mid = WidgetTag::<Label>::unique();
    let tag_bot = WidgetTag::<Label>::unique();

    let root = Flex::column()
        .with_fixed(NewWidget::new(Label::new("Header line stays unchanged")).with_tag(tag_top))
        .with_fixed(NewWidget::new(Label::new("Row 1: initial text")).with_tag(tag_mid))
        .with_fixed(NewWidget::new(Label::new("Row 2: footer stays unchanged")).with_tag(tag_bot))
        .prepare()
        .with_props(Padding::all(16.px()));

    let width = 640u32;
    let height = 240u32;
    let mut host = MasonryHost::new(root, HostConfig::new(width, height, load_test_fonts()));
    let mut renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    let mut dirty_buf = LayerBuffer::new(width, height);
    let mut full_buf = LayerBuffer::new(width, height);
    let mut tracker = DirtyRectTracker::new();

    // First draw initializes both buffers cleanly.
    let (plan, a11y) = host.redraw_if_needed().expect("initial draw needed");
    assert!(a11y.is_none(), "AccessKit must stay disabled by default");
    let init_res = rasterize_root_layer(&mut renderer, &plan, 1.0, &[], &mut dirty_buf)
        .expect("initial rasterize");
    assert!(init_res.full_redraw);
    assert_eq!(init_res.rasterized_pixels, u64::from(width * height));

    // A no-op frame causes 0 redraws.
    assert!(
        !host.needs_redraw(),
        "needs_anim={}, needs_rewrite={}, signals={:?}",
        host.render_root().needs_anim(),
        host.render_root().needs_rewrite_passes(),
        host.signals()
    );
    assert!(host.redraw_if_needed().is_none());

    // Record old bounding box of the middle label, then mutate ONLY the middle label.
    let mid_id = host.get_widget_with_tag(tag_mid).expect("mid label").id();
    let old_rect = host.widget_bounding_box(mid_id).expect("old bbox");
    tracker.mark_logical_rect(old_rect, 1.0, width, height);

    host.edit_widget_with_tag(tag_mid, |mut label| {
        Label::set_text(&mut label, "Row 1: UPDATED 日本 café 🎉");
    });
    let new_rect = host.widget_bounding_box(mid_id).expect("new bbox");
    tracker.mark_logical_rect(new_rect, 1.0, width, height);

    let dirty_rects = tracker.take(width, height);
    assert_eq!(dirty_rects.len(), 1);
    assert!(
        dirty_rects[0].area() < u64::from(width * height) / 4,
        "dirty rect should be a small fraction of the pane: {:?}",
        dirty_rects[0]
    );

    let (plan, _) = host.redraw_if_needed().expect("redraw after label change");
    let partial = rasterize_root_layer(&mut renderer, &plan, 1.0, &dirty_rects, &mut dirty_buf)
        .expect("dirty-rect rasterize");
    assert!(!partial.full_redraw);
    assert_eq!(partial.rasterized_pixels, dirty_rects[0].area());

    // Render the exact same scene from scratch into full_buf and assert pixel-for-pixel equality.
    let root_layer = plan.root_layer().expect("root layer");
    let masonry_core::app::VisualLayerKind::Scene(scene) = &root_layer.kind else {
        panic!("expected scene root layer");
    };
    let mut reference_renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    reference_renderer
        .render_full(scene, Affine::IDENTITY, &mut full_buf)
        .expect("full rasterize");

    if dirty_buf.pixels() != full_buf.pixels() {
        let mut diffs = 0usize;
        let mut min_x = u32::MAX;
        let mut min_y = u32::MAX;
        let mut max_x = 0u32;
        let mut max_y = 0u32;
        for y in 0..height {
            for x in 0..width {
                if dirty_buf.pixel(x, y) != full_buf.pixel(x, y) {
                    diffs += 1;
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }
        panic!(
            "dirty-rect mismatch: {diffs} pixels differ in ({min_x}..={max_x}, {min_y}..={max_y}), \
             sample dirty={:?} vs full={:?}; \
             dirty_rects={dirty_rects:?}, top={:?}, mid_old={old_rect:?}, mid_new={new_rect:?}, bot={:?}",
            dirty_buf.pixel(min_x, min_y),
            full_buf.pixel(min_x, min_y),
            host.widget_bounding_box(host.get_widget_with_tag(tag_top).unwrap().id()),
            host.widget_bounding_box(host.get_widget_with_tag(tag_bot).unwrap().id()),
        );
    }

    // Ensure the rendered image is not blank (glyphs actually painted).
    let bg = [0x1Du8, 0x1D, 0x1D, 0xFF];
    let non_bg_pixels = dirty_buf
        .pixels()
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| **px != bg)
        .count();
    assert!(
        non_bg_pixels > 100,
        "expected visible rendered text pixels, found {non_bg_pixels}"
    );
}

/// The original needs 11 ms for each frame with a new letter, see `third_party/vello_cpu/README.md`. After
/// an update of Masonry, cargo would use it again without an error.
#[test]
fn the_renderer_is_the_one_that_was_changed() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2);
    let lock = std::fs::read_to_string(root.unwrap().join("Cargo.lock")).unwrap();
    let packages = lock.split("[[package]]");
    let used: Vec<_> = packages
        .filter(|it| it.contains("\nname = \"vello_cpu\"\n"))
        .collect();
    assert_eq!(used.len(), 1);
    // One from the repository has no source.
    assert!(!used[0].contains("\nsource = "), "{}", used[0]);
}

/// The letters need several pages of the atlas, and old ones make room for new ones.
#[test]
fn many_letters_look_the_same_as_in_a_new_atlas() {
    let (width, height) = (640, 120);
    let tag = WidgetTag::<Label>::unique();
    let label = Label::new("").with_style(StyleProperty::FontSize(40.0));
    let root = Flex::column()
        .with_fixed(NewWidget::new(label).with_tag(tag))
        .prepare();
    let mut host = MasonryHost::new(root, HostConfig::new(width, height, load_test_fonts()));
    let mut renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    let letters: Vec<_> = (0x21..0x250).chain(0x370..0x530).collect();
    for step in 0..150 {
        let from = step * 16 % (letters.len() - 16);
        // Every third one comes back after a while.
        let from = if step % 3 == 0 { from / 8 } else { from };
        let text = letters[from..from + 16].iter().copied();
        let text: String = text.filter_map(char::from_u32).collect();
        host.edit_widget_with_tag(tag, |mut label| Label::set_text(&mut label, text.as_str()));
        let (plan, _) = host.redraw_if_needed().expect("another text");
        let mut pictures = [(); 2].map(|()| LayerBuffer::new(width, height));
        let mut new = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
        for (renderer, picture) in [&mut renderer, &mut new].into_iter().zip(&mut pictures) {
            rasterize_root_layer(renderer, &plan, 1.0, &[], picture).expect("it is drawn");
        }
        // Where a letter lies in the atlas changes how its edges are rounded, by 1 of 255.
        let (old, new) = (pictures[0].pixels(), pictures[1].pixels());
        let is_same = old.iter().zip(new).all(|(a, b)| a.abs_diff(*b) <= 1);
        assert!(is_same, "{text}");
        let is_blank = old.as_chunks::<4>().0.iter().all(|it| it[..] == old[..4]);
        assert!(!is_blank, "there is no text");
    }
}
