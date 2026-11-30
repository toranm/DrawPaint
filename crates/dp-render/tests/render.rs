//! Renders on a real (or software) GPU and checks the resulting pixels.

use dp_brush::{BrushKind, BrushParams, Dab, StrokeBuilder};
use dp_core::{BlendMode, Document, Edit, History, LayerId, LayerProps, Mask, Rect, Snapshot};
use dp_render::{CanvasRenderer, StrokeStyle, CANVAS_FORMAT};
use glam::vec2;

const SIZE: u32 = 256;
const BLUE: StrokeStyle = StrokeStyle::plain([0.0, 0.0, 1.0], 40.0);

/// Returns `None` when the machine has no usable graphics adapter.
///
/// Set `DP_REQUIRE_GPU=1` (as CI does) to turn that into a failure instead of
/// a silently skipped test.
fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()));
    let adapter = match adapter {
        Ok(adapter) => adapter,
        Err(error) => {
            assert!(std::env::var_os("DP_REQUIRE_GPU").is_none(), "no graphics adapter: {error}");
            eprintln!("skipping: no graphics adapter ({error})");
            return None;
        }
    };
    Some(pollster::block_on(adapter.request_device(&Default::default())).expect("create device"))
}

/// Software Vulkan drivers have crashed when several devices compile shaders
/// at the same time, which only parallel tests do. GPU tests take turns.
static GPU: std::sync::Mutex<()> = std::sync::Mutex::new(());

type GpuTurn = std::sync::MutexGuard<'static, ()>;

/// The first element keeps other GPU tests waiting; hold it for the whole test.
fn setup() -> Option<(GpuTurn, Document, CanvasRenderer)> {
    // A test that failed while holding the lock must not fail the others.
    let turn = GPU.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (device, queue) = device()?;
    let document = Document::new(SIZE, SIZE).unwrap();
    let renderer = CanvasRenderer::new(&device, &queue, CANVAS_FORMAT, &document);
    Some((turn, document, renderer))
}

fn pixel(pixels: &[u8], x: u32, y: u32) -> [u8; 4] {
    let i = ((y * SIZE + x) * 4) as usize;
    pixels[i..i + 4].try_into().unwrap()
}

fn close(actual: [u8; 4], expected: [u8; 4]) -> bool {
    actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 2)
}

fn full() -> Rect {
    Rect::from_size(SIZE, SIZE)
}

fn bounds(dabs: &[Dab]) -> Rect {
    dabs.iter()
        .fold(Rect::EMPTY, |rect, dab| rect.union(Rect::around_circle(dab.center, dab.radius + 1.0, full())))
}

fn save(name: &str, pixels: &[u8]) {
    if let Some(dir) = std::env::var_os("DP_TEST_OUTPUT") {
        dp_io::write_png(&std::path::Path::new(&dir).join(name), SIZE, SIZE, pixels).unwrap();
    }
}

fn solid(color: [u8; 4]) -> Vec<u8> {
    color.repeat((SIZE * SIZE) as usize)
}

/// Draws a straight stroke and commits it to `layer`.
fn stroke(renderer: &mut CanvasRenderer, layer: LayerId, params: BrushParams, points: &[(f32, f32, f32)]) {
    let mut dabs = Vec::new();
    let (x, y, pressure) = points[0];
    let mut builder = StrokeBuilder::begin(params, vec2(x, y), pressure, &mut dabs);
    for window in points.windows(2) {
        let ((x0, y0, p0), (x1, y1, p1)) = (window[0], window[1]);
        for i in 1..=50 {
            let t = i as f32 / 50.0;
            builder.extend(vec2(x0 + (x1 - x0) * t, y0 + (y1 - y0) * t), p0 + (p1 - p0) * t, &mut dabs);
        }
    }
    builder.finish(&mut dabs);
    renderer.begin_stroke();
    renderer.queue_dabs(&dabs);
    let style = StrokeStyle { opacity: params.opacity, erase: params.erase, ..BLUE };
    renderer.commit_stroke(layer, bounds(&dabs), style);
}

#[test]
fn pressure_stroke_reaches_the_layer_and_the_composite() {
    let Some((_turn, document, mut renderer)) = setup() else { return };
    let layer = document.active();
    let params = BrushParams { size: 40.0, min_size_ratio: 0.05, hardness: 0.9, ..Default::default() };
    stroke(&mut renderer, layer, params, &[(28.0, 128.0, 0.0), (228.0, 128.0, 1.0)]);

    // The layer itself is transparent except for the stroke.
    let pixels = renderer.pixels().read_rect(layer, full());
    assert_eq!(pixel(&pixels, 5, 5), [0, 0, 0, 0]);
    assert_eq!(pixel(&pixels, 200, 128), [0, 0, 255, 255]);

    let flat = renderer.flatten(&document);
    save("stroke.png", &flat);
    let white = [255, 255, 255, 255];
    let blue = [0, 0, 255, 255];
    assert_eq!(pixel(&flat, 5, 5), white);
    assert_eq!(pixel(&flat, 200, 128), blue);
    // Pressure made the stroke thicker towards the right: 12 px off the
    // centre line is paper at the thin end and ink at the thick end.
    assert_eq!(pixel(&flat, 60, 140), white);
    assert_eq!(pixel(&flat, 220, 140), blue);
    // The edge is antialiased: somewhere across it there is a blend.
    let column: Vec<[u8; 4]> = (128..160).map(|y| pixel(&flat, 200, y)).collect();
    assert!(column.iter().any(|p| *p != white && *p != blue), "no antialiased edge: {column:?}");
}

#[test]
fn stroke_opacity_caps_self_overlap() {
    let Some((_turn, document, mut renderer)) = setup() else { return };
    let layer = document.active();
    let params = BrushParams {
        size: 30.0,
        opacity: 0.5,
        hardness: 1.0,
        pressure_affects_size: false,
        ..Default::default()
    };
    // An X: the two arms cross at the centre within a single stroke.
    stroke(
        &mut renderer,
        layer,
        params,
        &[(40.0, 40.0, 1.0), (216.0, 216.0, 1.0), (216.0, 40.0, 1.0), (40.0, 216.0, 1.0)],
    );
    let pixels = renderer.pixels().read_rect(layer, full());
    save("overlap.png", &renderer.flatten(&document));
    let half = [0, 0, 128, 128];
    assert!(close(pixel(&pixels, 80, 80), half), "arm: {:?}", pixel(&pixels, 80, 80));
    assert!(close(pixel(&pixels, 128, 128), half), "crossing: {:?}", pixel(&pixels, 128, 128));
}

#[test]
fn low_flow_builds_up_to_full_coverage() {
    let Some((_turn, document, mut renderer)) = setup() else { return };
    let layer = document.active();
    let params = BrushParams {
        size: 40.0,
        flow: 0.02,
        spacing: 0.01,
        hardness: 1.0,
        pressure_affects_size: false,
        ..Default::default()
    };
    stroke(&mut renderer, layer, params, &[(60.0, 128.0, 1.0), (200.0, 128.0, 1.0)]);
    let pixels = renderer.pixels().read_rect(layer, full());
    // 100 overlapping dabs at 2 % reach 1 - 0.98^100 = 87 % in the middle.
    let alpha = pixel(&pixels, 128, 128)[3];
    assert!((216..=226).contains(&alpha), "alpha {alpha}");
}

#[test]
fn eraser_removes_paint() {
    let Some((_turn, document, mut renderer)) = setup() else { return };
    let layer = document.active();
    renderer.pixels().write_rect(layer, full(), &solid([255, 0, 0, 255]));
    let params = BrushParams {
        size: 30.0,
        hardness: 1.0,
        pressure_affects_size: false,
        erase: true,
        ..Default::default()
    };
    stroke(&mut renderer, layer, params, &[(40.0, 128.0, 1.0), (216.0, 128.0, 1.0)]);
    let pixels = renderer.pixels().read_rect(layer, full());
    assert_eq!(pixel(&pixels, 128, 128), [0, 0, 0, 0]);
    assert_eq!(pixel(&pixels, 128, 60), [255, 0, 0, 255]);
    // The paper shows through the erased band.
    let flat = renderer.flatten(&document);
    save("eraser.png", &flat);
    assert_eq!(pixel(&flat, 128, 128), [255, 255, 255, 255]);
}

#[test]
fn stroke_undo_and_redo_restore_pixels() {
    let Some((_turn, mut document, mut renderer)) = setup() else { return };
    let layer = document.active();
    let mut history = History::new(usize::MAX);

    let mut dabs = Vec::new();
    let params = BrushParams { size: 20.0, ..Default::default() };
    let mut builder = StrokeBuilder::begin(params, vec2(50.0, 50.0), 1.0, &mut dabs);
    builder.extend(vec2(150.0, 90.0), 1.0, &mut dabs);
    let rect = bounds(&dabs);
    renderer.begin_stroke();
    renderer.queue_dabs(&dabs);
    let before = renderer.commit_stroke(layer, rect, BLUE);
    history.record(Edit::Pixels { layer, snapshot: Snapshot::new(rect, &before) });

    let painted = renderer.pixels().read_rect(layer, full());
    assert_eq!(pixel(&painted, 100, 70), [0, 0, 255, 255]);

    assert!(history.undo(&mut document, renderer.pixels()));
    let undone = renderer.pixels().read_rect(layer, full());
    assert!(undone.iter().all(|&byte| byte == 0), "undo left paint behind");

    assert!(history.redo(&mut document, renderer.pixels()));
    assert_eq!(renderer.pixels().read_rect(layer, full()), painted);
}

#[test]
fn sub_rectangle_round_trip() {
    let Some((_turn, document, mut renderer)) = setup() else { return };
    let layer = document.active();
    // An odd width exercises the row padding of GPU copies.
    let rect = Rect::new(17, 33, 7, 5);
    let data: Vec<u8> = (0..rect.byte_len()).map(|i| (i * 7 % 256) as u8).collect();
    renderer.pixels().write_rect(layer, rect, &data);
    assert_eq!(renderer.pixels().read_rect(layer, rect), data);
    let all = renderer.pixels().read_rect(layer, full());
    assert_eq!(pixel(&all, 16, 33), [0, 0, 0, 0]);
    assert_eq!(pixel(&all, 17, 33), [data[0], data[1], data[2], data[3]]);
}

#[test]
fn blend_modes_and_layer_properties() {
    let Some((_turn, mut document, mut renderer)) = setup() else { return };
    let mut history = History::new(usize::MAX);
    let bottom = document.active();
    let top = document.new_layer();
    let top_id = top.id;
    assert!(history.perform(
        Edit::InsertLayer { index: 1, layer: top, pixels: None },
        &mut document,
        renderer.pixels()
    ));
    // Opaque mid-tones, premultiplied.
    renderer.pixels().write_rect(bottom, full(), &solid([204, 102, 51, 255]));
    renderer.pixels().write_rect(top_id, full(), &solid([128, 128, 255, 255]));

    let mut composite = |blend: BlendMode, opacity: f32, visible: bool| {
        let props = LayerProps { blend, opacity, visible, ..document.layer(top_id).unwrap().props.clone() };
        assert!(history.perform_props(top_id, props, &mut document));
        pixel(&renderer.flatten(&document), 10, 10)
    };
    // Bottom is (0.8, 0.4, 0.2) and top (0.5, 0.5, 1.0); expected values
    // follow the W3C compositing formulas.
    let cases = [
        (BlendMode::Normal, [128, 128, 255, 255]),
        (BlendMode::Multiply, [102, 51, 51, 255]),
        (BlendMode::Screen, [230, 179, 255, 255]),
        // Bottom red is light (screen-like), green and blue are dark (multiply-like).
        (BlendMode::Overlay, [204, 102, 102, 255]),
        (BlendMode::Add, [255, 230, 255, 255]),
        (BlendMode::Darken, [128, 102, 51, 255]),
        (BlendMode::Lighten, [204, 128, 255, 255]),
        (BlendMode::ColorDodge, [255, 205, 255, 255]),
        (BlendMode::ColorBurn, [153, 0, 51, 255]),
        (BlendMode::HardLight, [204, 103, 255, 255]),
        (BlendMode::SoftLight, [204, 102, 114, 255]),
        (BlendMode::Difference, [76, 26, 204, 255]),
        (BlendMode::Exclusion, [127, 128, 204, 255]),
        (BlendMode::Hue, [111, 111, 255, 255]),
        (BlendMode::Saturation, [191, 106, 64, 255]),
        (BlendMode::Color, [113, 113, 240, 255]),
        (BlendMode::Luminosity, [219, 117, 66, 255]),
    ];
    assert_eq!(cases.len(), BlendMode::ALL.len(), "every blend mode is covered");
    for (blend, expected) in cases {
        let actual = composite(blend, 1.0, true);
        assert!(close(actual, expected), "{blend:?}: {actual:?} != {expected:?}");
    }
    // Half opacity mixes halfway; a hidden layer shows only what is below.
    let half = composite(BlendMode::Normal, 0.5, true);
    assert!(close(half, [166, 115, 153, 255]), "half opacity: {half:?}");
    assert_eq!(composite(BlendMode::Normal, 1.0, false), [204, 102, 51, 255]);
}

#[test]
fn translucent_layers_composite_over_paper() {
    let Some((_turn, document, mut renderer)) = setup() else { return };
    let layer = document.active();
    // 50 % red, premultiplied.
    renderer.pixels().write_rect(layer, full(), &solid([128, 0, 0, 128]));
    let flat = renderer.flatten(&document);
    assert!(close(pixel(&flat, 3, 3), [255, 127, 127, 255]), "{:?}", pixel(&flat, 3, 3));
}

/// Fills `rect` of a layer with one premultiplied colour.
fn fill_rect(renderer: &mut CanvasRenderer, layer: LayerId, rect: Rect, color: [u8; 4]) {
    renderer.pixels().write_rect(layer, rect, &color.repeat((rect.width * rect.height) as usize));
}

fn add_layer(document: &mut Document, renderer: &mut CanvasRenderer, history: &mut History) -> LayerId {
    let layer = document.new_layer();
    let id = layer.id;
    let index = document.layers().len();
    assert!(history.perform(Edit::InsertLayer { index, layer, pixels: None }, document, renderer.pixels()));
    id
}

#[test]
fn clipped_layer_shows_only_over_its_base() {
    let Some((_turn, mut document, mut renderer)) = setup() else { return };
    let mut history = History::new(usize::MAX);
    let base = document.active();
    let top = add_layer(&mut document, &mut renderer, &mut history);
    // The base has paint only in its left half; the top layer is all red.
    fill_rect(&mut renderer, base, Rect::new(0, 0, SIZE / 2, SIZE), [0, 0, 255, 255]);
    renderer.pixels().write_rect(top, full(), &solid([255, 0, 0, 255]));

    let red = [255, 0, 0, 255];
    let white = [255, 255, 255, 255];
    let flat = renderer.flatten(&document);
    assert_eq!((pixel(&flat, 10, 10), pixel(&flat, 200, 10)), (red, red));

    let mut set = |document: &mut Document, id: LayerId, change: &dyn Fn(&mut LayerProps)| {
        let mut props = document.layer(id).unwrap().props.clone();
        change(&mut props);
        assert!(history.perform_props(id, props, document));
        history.close_props();
    };
    set(&mut document, top, &|props| props.clip = true);
    let flat = renderer.flatten(&document);
    assert_eq!(pixel(&flat, 10, 10), red);
    assert_eq!(pixel(&flat, 200, 10), white, "clipped away where the base is empty");

    // The clipped layer fades together with its base, as one group: the
    // red still fully covers the blue inside it.
    set(&mut document, base, &|props| props.opacity = 0.5);
    let flat = renderer.flatten(&document);
    assert!(close(pixel(&flat, 10, 10), [255, 127, 127, 255]), "{:?}", pixel(&flat, 10, 10));
    set(&mut document, base, &|props| props.visible = false);
    let flat = renderer.flatten(&document);
    assert_eq!(pixel(&flat, 10, 10), white);

    // A clipped bottom layer has nothing to clip to and shows normally.
    set(&mut document, base, &|props| {
        props.visible = true;
        props.opacity = 1.0;
        props.clip = true;
    });
    let flat = renderer.flatten(&document);
    assert_eq!(pixel(&flat, 10, 10), red);
}

#[test]
fn alpha_lock_recolours_without_changing_transparency() {
    let Some((_turn, document, mut renderer)) = setup() else { return };
    let layer = document.active();
    // Left half opaque red, right half empty.
    fill_rect(&mut renderer, layer, Rect::new(0, 0, SIZE / 2, SIZE), [255, 0, 0, 255]);
    let alpha_before: Vec<u8> =
        renderer.pixels().read_rect(layer, full()).chunks_exact(4).map(|p| p[3]).collect();

    let mut dabs = Vec::new();
    let params = BrushParams { size: 40.0, pressure_affects_size: false, ..Default::default() };
    let mut builder = StrokeBuilder::begin(params, vec2(40.0, 128.0), 1.0, &mut dabs);
    builder.extend(vec2(216.0, 128.0), 1.0, &mut dabs);
    renderer.begin_stroke();
    renderer.queue_dabs(&dabs);
    renderer.commit_stroke(layer, bounds(&dabs), StrokeStyle { alpha_lock: true, ..BLUE });

    let pixels = renderer.pixels().read_rect(layer, full());
    assert_eq!(pixel(&pixels, 60, 128), [0, 0, 255, 255], "existing paint is recoloured");
    assert_eq!(pixel(&pixels, 200, 128), [0, 0, 0, 0], "empty pixels stay empty");
    let alpha_after: Vec<u8> = pixels.chunks_exact(4).map(|p| p[3]).collect();
    assert_eq!(alpha_before, alpha_after);

    // Erasing is refused outright under alpha lock.
    renderer.begin_stroke();
    renderer.queue_dabs(&dabs);
    renderer.commit_stroke(layer, bounds(&dabs), StrokeStyle { alpha_lock: true, erase: true, ..BLUE });
    assert_eq!(renderer.pixels().read_rect(layer, full()), pixels);
}

#[test]
fn selection_limits_strokes() {
    let Some((_turn, document, mut renderer)) = setup() else { return };
    let layer = document.active();
    let selection = Mask::from_rect(SIZE, SIZE, Rect::new(100, 0, 56, SIZE));
    renderer.set_selection(Some(&selection));

    let mut dabs = Vec::new();
    let params = BrushParams { size: 40.0, pressure_affects_size: false, ..Default::default() };
    let mut builder = StrokeBuilder::begin(params, vec2(40.0, 128.0), 1.0, &mut dabs);
    builder.extend(vec2(216.0, 128.0), 1.0, &mut dabs);
    let paint = |renderer: &mut CanvasRenderer| {
        renderer.begin_stroke();
        renderer.queue_dabs(&dabs);
        renderer.commit_stroke(layer, bounds(&dabs), BLUE);
        renderer.pixels().read_rect(layer, full())
    };

    let pixels = paint(&mut renderer);
    assert_eq!(pixel(&pixels, 128, 128), [0, 0, 255, 255]);
    assert_eq!(pixel(&pixels, 60, 128), [0, 0, 0, 0], "left of the selection");
    assert_eq!(pixel(&pixels, 200, 128), [0, 0, 0, 0], "right of the selection");

    // Deselecting lifts the limit.
    renderer.set_selection(None);
    let pixels = paint(&mut renderer);
    assert_eq!(pixel(&pixels, 60, 128), [0, 0, 255, 255]);
}

#[test]
fn merging_down_matches_the_composite() {
    let Some((_turn, mut document, mut renderer)) = setup() else { return };
    let mut history = History::new(usize::MAX);
    let bottom = document.active();
    let top = add_layer(&mut document, &mut renderer, &mut history);
    // Bottom: opaque orange on the left half. Top: translucent blue band.
    fill_rect(&mut renderer, bottom, Rect::new(0, 0, SIZE / 2, SIZE), [204, 102, 51, 255]);
    fill_rect(&mut renderer, top, Rect::new(0, 100, SIZE, 56), [64, 64, 128, 128]);
    let mut props = document.layer(top).unwrap().props.clone();
    props.blend = BlendMode::Multiply;
    props.opacity = 0.75;
    history.perform_props(top, props, &mut document);
    history.close_props();
    let expected = renderer.flatten(&document);

    let above = document.layer(top).unwrap().clone();
    let merged = renderer.merged_pixels(bottom, &above).unwrap();
    let merge = Edit::Group(vec![
        Edit::Pixels { layer: bottom, snapshot: Snapshot::new(full(), &merged) },
        Edit::RemoveLayer { id: top },
    ]);
    assert!(history.perform(merge, &mut document, renderer.pixels()));
    assert_eq!(document.layers().len(), 1);
    // One layer now shows exactly what the two showed before.
    let flat = renderer.flatten(&document);
    let worst = flat.iter().zip(&expected).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
    assert!(worst <= 1, "merged image differs from the composite by {worst}");

    history.undo(&mut document, renderer.pixels());
    assert_eq!(document.layers().len(), 2);
    assert_eq!(renderer.flatten(&document), expected);
}

#[test]
fn clipping_groups_stack_and_blend_as_one() {
    let Some((_turn, mut document, mut renderer)) = setup() else { return };
    let mut history = History::new(usize::MAX);
    let bottom = document.active();
    let base = add_layer(&mut document, &mut renderer, &mut history);
    let shade = add_layer(&mut document, &mut renderer, &mut history);
    let light = add_layer(&mut document, &mut renderer, &mut history);
    // An opaque orange floor; a grey base on the left half; two layers
    // clipped to the base: a multiply shade and a translucent white light.
    renderer.pixels().write_rect(bottom, full(), &solid([204, 102, 51, 255]));
    fill_rect(&mut renderer, base, Rect::new(0, 0, SIZE / 2, SIZE), [128, 128, 128, 255]);
    renderer.pixels().write_rect(shade, full(), &solid([128, 128, 255, 255]));
    renderer.pixels().write_rect(light, full(), &solid([128, 128, 128, 128]));
    let mut set = |document: &mut Document, id: LayerId, change: &dyn Fn(&mut LayerProps)| {
        let mut props = document.layer(id).unwrap().props.clone();
        change(&mut props);
        assert!(history.perform_props(id, props, document));
        history.close_props();
    };
    set(&mut document, shade, &|props| {
        props.clip = true;
        props.blend = BlendMode::Multiply;
    });
    set(&mut document, light, &|props| props.clip = true);

    let flat = renderer.flatten(&document);
    // Inside the base: grey x (0.5, 0.5, 1) = (64, 64, 128), then half
    // white over it = (160, 160, 192).
    assert!(close(pixel(&flat, 10, 10), [160, 160, 192, 255]), "{:?}", pixel(&flat, 10, 10));
    // Outside the base neither clipped layer shows: only the floor.
    assert_eq!(pixel(&flat, 200, 10), [204, 102, 51, 255]);

    // The base's own mode applies to the finished group.
    set(&mut document, base, &|props| props.blend = BlendMode::Multiply);
    let flat = renderer.flatten(&document);
    // (160, 160, 192) x floor (0.8, 0.4, 0.2) = (128, 64, 38).
    assert!(close(pixel(&flat, 10, 10), [128, 64, 38, 255]), "{:?}", pixel(&flat, 10, 10));
}

#[test]
fn layers_below_a_stroke_are_composited_once_and_reused() {
    let Some((_turn, mut document, mut renderer)) = setup() else { return };
    let mut history = History::new(usize::MAX);
    let bottom = document.active();
    let middle = add_layer(&mut document, &mut renderer, &mut history);
    let top = add_layer(&mut document, &mut renderer, &mut history);
    renderer.pixels().write_rect(bottom, full(), &solid([0, 255, 0, 255]));
    fill_rect(&mut renderer, top, Rect::new(0, 0, SIZE, 20), [255, 0, 0, 255]);

    // Two frames of the same stroke on the middle layer.
    let frame = |renderer: &mut CanvasRenderer, document: &Document, dabs: &[Dab]| {
        renderer.queue_dabs(dabs);
        renderer.flatten_with(document, Some((middle, dp_render::Preview::Stroke(BLUE))))
    };
    let dab = |x: f32| Dab::round(vec2(x, 128.0), 20.0, 1.0, 1.0);
    renderer.begin_stroke();
    let first = frame(&mut renderer, &document, &[dab(60.0)]);
    assert_eq!(pixel(&first, 60, 128), [0, 0, 255, 255]);
    assert_eq!(pixel(&first, 150, 128), [0, 255, 0, 255], "the layer below shows");
    assert_eq!(pixel(&first, 60, 10), [255, 0, 0, 255], "the layer above shows");
    let second = frame(&mut renderer, &document, &[dab(150.0)]);
    assert_eq!(pixel(&second, 60, 128), [0, 0, 255, 255]);
    assert_eq!(pixel(&second, 150, 128), [0, 0, 255, 255]);
    assert_eq!(pixel(&second, 200, 128), [0, 255, 0, 255]);

    // Once the stroke is over, a change below it shows at once: what was
    // kept for the stroke is not reused by mistake.
    renderer.commit_stroke(middle, full(), BLUE);
    renderer.pixels().write_rect(bottom, full(), &solid([255, 255, 0, 255]));
    let after = renderer.flatten(&document);
    assert_eq!(pixel(&after, 200, 128), [255, 255, 0, 255]);
    // And a new stroke on the same layer builds on the new picture.
    renderer.begin_stroke();
    let third = frame(&mut renderer, &document, &[dab(60.0)]);
    assert_eq!(pixel(&third, 200, 128), [255, 255, 0, 255]);
}

/// Inserts a new folder at the top and returns its id.
fn add_folder(document: &mut Document, renderer: &mut CanvasRenderer, history: &mut History) -> LayerId {
    let folder = document.new_folder();
    let id = folder.id;
    let index = document.layers().len();
    assert!(history.perform(
        Edit::InsertLayer { index, layer: folder, pixels: None },
        document,
        renderer.pixels()
    ));
    id
}

/// Moves a top-level layer into `folder`, as its topmost content.
fn move_into(
    document: &mut Document,
    renderer: &mut CanvasRenderer,
    history: &mut History,
    id: LayerId,
    folder: LayerId,
) {
    // The folder's position once the moved layers are taken out of the list.
    let block = document.block(id).unwrap();
    let folder_index = document.index_of(folder).unwrap();
    let to = if block.start < folder_index { folder_index - block.len() } else { folder_index };
    let edit = Edit::MoveLayer { id, to, parent: Some(folder) };
    assert!(history.perform(edit, document, renderer.pixels()));
}

#[test]
fn folders_composite_their_contents_as_one() {
    let Some((_turn, mut document, mut renderer)) = setup() else { return };
    let mut history = History::new(usize::MAX);
    let floor = document.active();
    let red = add_layer(&mut document, &mut renderer, &mut history);
    let blue = add_layer(&mut document, &mut renderer, &mut history);
    let folder = add_folder(&mut document, &mut renderer, &mut history);
    move_into(&mut document, &mut renderer, &mut history, red, folder);
    move_into(&mut document, &mut renderer, &mut history, blue, folder);
    // Floor: green everywhere. In the folder: red on the left half, with a
    // blue band across the middle on top of it.
    renderer.pixels().write_rect(floor, full(), &solid([0, 255, 0, 255]));
    fill_rect(&mut renderer, red, Rect::new(0, 0, SIZE / 2, SIZE), [255, 0, 0, 255]);
    fill_rect(&mut renderer, blue, Rect::new(0, 100, SIZE, 56), [0, 0, 255, 255]);
    let mut set = |document: &mut Document, id: LayerId, change: &dyn Fn(&mut LayerProps)| {
        let mut props = document.layer(id).unwrap().props.clone();
        change(&mut props);
        assert!(history.perform_props(id, props, document));
        history.close_props();
    };

    let flat = renderer.flatten(&document);
    assert_eq!(pixel(&flat, 10, 10), [255, 0, 0, 255]);
    assert_eq!(pixel(&flat, 10, 128), [0, 0, 255, 255]);
    assert_eq!(pixel(&flat, 200, 10), [0, 255, 0, 255]);

    // Half-transparent folder: its contents fade as one picture, so the red
    // under the blue band does not show through it.
    set(&mut document, folder, &|props| props.opacity = 0.5);
    let flat = renderer.flatten(&document);
    assert!(close(pixel(&flat, 10, 128), [0, 128, 128, 255]), "{:?}", pixel(&flat, 10, 128));
    assert!(close(pixel(&flat, 10, 10), [128, 128, 0, 255]), "{:?}", pixel(&flat, 10, 10));

    // A folder's blend mode applies to the folder as a whole.
    set(&mut document, folder, &|props| {
        props.opacity = 1.0;
        props.blend = BlendMode::Multiply;
    });
    let flat = renderer.flatten(&document);
    assert_eq!(pixel(&flat, 10, 10), [0, 0, 0, 255], "red x green");
    assert_eq!(pixel(&flat, 200, 10), [0, 255, 0, 255], "empty parts of the folder change nothing");

    // Hiding the folder hides everything in it.
    set(&mut document, folder, &|props| props.visible = false);
    let flat = renderer.flatten(&document);
    assert_eq!(pixel(&flat, 10, 128), [0, 255, 0, 255]);
}

#[test]
fn layers_clip_to_folders_and_strokes_show_inside_them() {
    let Some((_turn, mut document, mut renderer)) = setup() else { return };
    let mut history = History::new(usize::MAX);
    let floor = document.active();
    let shape = add_layer(&mut document, &mut renderer, &mut history);
    let outer = add_folder(&mut document, &mut renderer, &mut history);
    let inner = add_folder(&mut document, &mut renderer, &mut history);
    // floor, [outer: [inner: shape]], then a layer clipped to the outer folder.
    move_into(&mut document, &mut renderer, &mut history, shape, inner);
    move_into(&mut document, &mut renderer, &mut history, inner, outer);
    let shade = add_layer(&mut document, &mut renderer, &mut history);
    renderer.pixels().write_rect(floor, full(), &solid([0, 255, 0, 255]));
    fill_rect(&mut renderer, shape, Rect::new(0, 0, SIZE / 2, SIZE), [255, 0, 0, 255]);
    renderer.pixels().write_rect(shade, full(), &solid([255, 255, 255, 255]));
    let mut props = document.layer(shade).unwrap().props.clone();
    props.clip = true;
    history.perform_props(shade, props, &mut document);

    let flat = renderer.flatten(&document);
    assert_eq!(pixel(&flat, 10, 10), [255, 255, 255, 255], "white only where the folder has paint");
    assert_eq!(pixel(&flat, 200, 10), [0, 255, 0, 255]);

    // A stroke on the layer two folders deep shows while it is being
    // drawn, and the clipped layer follows the folder's new shape.
    let dab = Dab::round(vec2(200.0, 128.0), 20.0, 1.0, 1.0);
    renderer.begin_stroke();
    renderer.queue_dabs(&[dab]);
    let preview = renderer.flatten_with(&document, Some((shape, dp_render::Preview::Stroke(BLUE))));
    assert_eq!(pixel(&preview, 200, 128), [255, 255, 255, 255]);
    assert_eq!(pixel(&preview, 200, 10), [0, 255, 0, 255]);
    // A second frame of the same stroke reuses what is below the folder.
    renderer.queue_dabs(&[Dab { center: vec2(200.0, 30.0), ..dab }]);
    let preview = renderer.flatten_with(&document, Some((shape, dp_render::Preview::Stroke(BLUE))));
    assert_eq!(pixel(&preview, 200, 30), [255, 255, 255, 255]);
    assert_eq!(pixel(&preview, 240, 240), [0, 255, 0, 255]);
}

/// Commits a straight stroke of evenly spaced dabs with the given style.
fn straight_stroke(
    renderer: &mut CanvasRenderer,
    layer: LayerId,
    from: (f32, f32),
    to: (f32, f32),
    style: StrokeStyle,
) {
    let steps = 60;
    let dabs: Vec<Dab> = (0..=steps)
        .map(|i| {
            let t = i as f32 / steps as f32;
            let center = vec2(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            Dab::round(center, style.size * 0.5, 0.6, 0.5)
        })
        .collect();
    renderer.begin_stroke();
    renderer.queue_dabs(&dabs);
    renderer.commit_stroke(layer, bounds(&dabs), style);
}

#[test]
fn blur_brush_softens_only_where_it_passes() {
    let Some((_turn, document, mut renderer)) = setup() else { return };
    let layer = document.active();
    // A hard vertical edge: red on the left half, nothing on the right.
    fill_rect(&mut renderer, layer, Rect::new(0, 0, SIZE / 2, SIZE), [255, 0, 0, 255]);
    let style = StrokeStyle { kind: BrushKind::Blur, size: 50.0, ..BLUE };
    // Across the edge, in the upper part of the canvas only.
    straight_stroke(&mut renderer, layer, (90.0, 60.0), (170.0, 60.0), style);

    let pixels = renderer.pixels().read_rect(layer, full());
    // Just inside each side of the edge the stroke mixed the two.
    let left = pixel(&pixels, 126, 60);
    let right = pixel(&pixels, 129, 60);
    assert!(left[3] < 250 && left[3] > 100, "softened on the red side: {left:?}");
    assert!(right[3] > 5 && right[3] < 150, "bled into the empty side: {right:?}");
    assert_eq!(left[1], 0, "blurring never invents colour");
    // Away from the stroke the edge is as sharp as before.
    assert_eq!(pixel(&pixels, 127, 200), [255, 0, 0, 255]);
    assert_eq!(pixel(&pixels, 128, 200), [0, 0, 0, 0]);
    // Flat areas are unchanged even under the brush.
    assert_eq!(pixel(&pixels, 95, 60), [255, 0, 0, 255]);

    // With alpha lock the stroke may not change coverage at all.
    let before: Vec<u8> = pixels.chunks_exact(4).map(|p| p[3]).collect();
    let locked = StrokeStyle { alpha_lock: true, ..style };
    straight_stroke(&mut renderer, layer, (90.0, 200.0), (170.0, 200.0), locked);
    let after: Vec<u8> = renderer.pixels().read_rect(layer, full()).chunks_exact(4).map(|p| p[3]).collect();
    assert_eq!(before, after);
}

#[test]
fn smudge_brush_drags_paint_along_the_stroke() {
    let Some((_turn, document, mut renderer)) = setup() else { return };
    let layer = document.active();
    fill_rect(&mut renderer, layer, Rect::new(0, 0, SIZE / 2, SIZE), [255, 0, 0, 255]);
    let style = StrokeStyle { kind: BrushKind::Smudge, size: 30.0, ..BLUE };
    // From inside the red, out into the empty half.
    straight_stroke(&mut renderer, layer, (100.0, 60.0), (190.0, 60.0), style);

    let pixels = renderer.pixels().read_rect(layer, full());
    // Red was pulled past the edge, fading with distance.
    let near = pixel(&pixels, 140, 60);
    let far = pixel(&pixels, 180, 60);
    assert!(near[3] > 60, "paint was dragged out: {near:?}");
    assert!(near[3] > far[3], "and thins out further along: {near:?} then {far:?}");
    assert_eq!((near[1], near[2]), (0, 0), "smudging uses the paint that is there, not the brush colour");
    // Outside the stroke's path nothing moved.
    assert_eq!(pixel(&pixels, 140, 120), [0, 0, 0, 0]);
    assert_eq!(pixel(&pixels, 100, 120), [255, 0, 0, 255]);

    // Dragging the other way pulls emptiness into the paint.
    straight_stroke(&mut renderer, layer, (160.0, 200.0), (90.0, 200.0), style);
    let pixels = renderer.pixels().read_rect(layer, full());
    assert!(pixel(&pixels, 118, 200)[3] < 230, "{:?}", pixel(&pixels, 118, 200));

    // The selection limits the smudge: nothing outside it changes.
    let selection = Mask::from_rect(SIZE, SIZE, Rect::new(0, 0, SIZE / 2, SIZE));
    renderer.set_selection(Some(&selection));
    let before = renderer.pixels().read_rect(layer, full());
    straight_stroke(&mut renderer, layer, (100.0, 20.0), (190.0, 20.0), style);
    let after = renderer.pixels().read_rect(layer, full());
    assert_eq!(pixel(&after, 140, 20), pixel(&before, 140, 20));
    assert_eq!(pixel(&after, 140, 20), [0, 0, 0, 0]);
}

/// Commits one hard dab with the given shape and returns the layer.
fn stamp(renderer: &mut CanvasRenderer, layer: LayerId, dab: Dab, style: StrokeStyle) -> Vec<u8> {
    renderer.begin_stroke();
    renderer.queue_dabs(&[dab]);
    renderer.commit_stroke(layer, full(), style);
    renderer.pixels().read_rect(layer, full())
}

#[test]
fn tip_shape_roundness_and_angle() {
    let Some((_turn, document, mut renderer)) = setup() else { return };
    let layer = document.active();
    let dab = Dab::round(vec2(128.0, 128.0), 40.0, 1.0, 1.0);
    let painted = |pixels: &[u8], x: u32, y: u32| pixel(pixels, x, y)[3] == 255;
    let empty = |pixels: &[u8], x: u32, y: u32| pixel(pixels, x, y)[3] == 0;
    let clear = |renderer: &mut CanvasRenderer| {
        renderer.pixels().write_rect(layer, full(), &solid([0, 0, 0, 0]));
    };

    // Round: the corner of its box stays empty. Square: it is filled.
    let round = stamp(&mut renderer, layer, dab, BLUE);
    assert!(painted(&round, 128, 95) && empty(&round, 160, 96));
    clear(&mut renderer);
    let square = stamp(&mut renderer, layer, dab, StrokeStyle { tip: dp_brush::BrushTip::Square, ..BLUE });
    assert!(painted(&square, 160, 96) && painted(&square, 96, 160) && empty(&square, 172, 128));
    save("tip_square.png", &square);

    // Flattened: wide as before, a quarter as tall.
    clear(&mut renderer);
    let flat = stamp(&mut renderer, layer, Dab { roundness: 0.25, ..dab }, BLUE);
    assert!(painted(&flat, 160, 128) && painted(&flat, 128, 135) && empty(&flat, 128, 142));
    // Turned a quarter: tall instead of wide.
    clear(&mut renderer);
    let turned = Dab { roundness: 0.25, angle: std::f32::consts::FRAC_PI_2, ..dab };
    let upright = stamp(&mut renderer, layer, turned, BLUE);
    assert!(painted(&upright, 128, 160) && painted(&upright, 135, 128) && empty(&upright, 142, 128));
    save("tip_flat_turned.png", &upright);
}

#[test]
fn textured_tips_and_paper_break_up_the_paint() {
    let Some((_turn, document, mut renderer)) = setup() else { return };
    let layer = document.active();
    let dab = Dab::round(vec2(128.0, 128.0), 100.0, 1.0, 1.0);
    let coverage = |pixels: &[u8]| pixels.chunks_exact(4).map(|p| u64::from(p[3])).sum::<u64>();
    let solid_cover = coverage(&stamp(&mut renderer, layer, dab, BLUE));

    for texture in dp_brush::builtin_textures() {
        renderer.pixels().write_rect(layer, full(), &solid([0, 0, 0, 0]));
        let (style, what) = match texture.used_as {
            dp_brush::TextureUse::Tip => {
                (StrokeStyle { tip: dp_brush::BrushTip::Texture(texture.id), ..BLUE }, "tip")
            }
            dp_brush::TextureUse::Paper => (StrokeStyle { paper: texture.id, grain: 1.0, ..BLUE }, "paper"),
        };
        let pixels = stamp(&mut renderer, layer, dab, style);
        save(&format!("texture_{}.png", texture.id), &pixels);
        let cover = coverage(&pixels);
        // Some paint, clearly less than the solid disc, and nothing outside it.
        assert!(cover > solid_cover / 20 && cover < solid_cover * 9 / 10, "{what} {}: {cover}", texture.name);
        assert_eq!(pixel(&pixels, 10, 10)[3], 0);
        let alphas: std::collections::HashSet<u8> = pixels.chunks_exact(4).map(|p| p[3]).collect();
        assert!(alphas.len() > 20, "{what} {} has texture", texture.name);
    }

    // Paper with no grain, or an unknown texture, paints like a plain brush.
    renderer.pixels().write_rect(layer, full(), &solid([0, 0, 0, 0]));
    let plain = StrokeStyle { paper: 101, grain: 0.0, tip: dp_brush::BrushTip::Texture(424242), ..BLUE };
    assert_eq!(coverage(&stamp(&mut renderer, layer, dab, plain)), solid_cover);
}

/// Fills the left half of `layer` with opaque red and the right with
/// half-transparent green.
fn two_tone(renderer: &mut CanvasRenderer, layer: LayerId) {
    let mut pixels = Vec::new();
    for _ in 0..SIZE {
        for x in 0..SIZE {
            pixels.extend_from_slice(if x < SIZE / 2 { &[200, 40, 40, 255] } else { &[0, 100, 0, 128] });
        }
    }
    renderer.pixels().write_rect(layer, full(), &pixels);
}

#[test]
fn colour_filters_change_colour_and_keep_alpha() {
    use dp_core::Filter;
    let Some((_turn, document, mut renderer)) = setup() else { return };
    let layer = document.active();
    let run = |renderer: &mut CanvasRenderer, filter| {
        two_tone(renderer, layer);
        let before = renderer.commit_filter(layer, filter);
        assert_eq!(pixel(&before, 10, 10), [200, 40, 40, 255], "the pixels from before are returned");
        renderer.pixels().read_rect(layer, full())
    };

    let inverted = run(&mut renderer, Filter::Invert);
    assert!(close(pixel(&inverted, 10, 10), [55, 215, 215, 255]));
    // Premultiplied green 100/128 is straight 0.78; inverted, 0.22 of 128.
    assert!(close(pixel(&inverted, 200, 10), [128, 28, 128, 128]));

    let gray = pixel(&run(&mut renderer, Filter::Grayscale), 10, 10);
    assert!(gray[0] == gray[1] && gray[1] == gray[2] && gray[3] == 255, "{gray:?}");
    assert!((80..=95).contains(&gray[0]), "{gray:?}");

    let brighter = run(&mut renderer, Filter::BrightnessContrast { brightness: 0.2, contrast: 0.0 });
    assert!(close(pixel(&brighter, 10, 10), [251, 91, 91, 255]));
    let flat = run(&mut renderer, Filter::BrightnessContrast { brightness: 0.0, contrast: -1.0 });
    assert!(close(pixel(&flat, 10, 10), [128, 128, 128, 255]));

    // A third of a turn takes red to green.
    let turned = run(&mut renderer, Filter::HueSaturation { hue: 120.0, saturation: 0.0, lightness: 0.0 });
    assert!(close(pixel(&turned, 10, 10), [40, 200, 40, 255]), "{:?}", pixel(&turned, 10, 10));
    let dull = pixel(
        &run(&mut renderer, Filter::HueSaturation { hue: 0.0, saturation: -1.0, lightness: 0.0 }),
        10,
        10,
    );
    assert!(dull[0].abs_diff(dull[1]) <= 2 && dull[1].abs_diff(dull[2]) <= 2, "{dull:?}");
    let black = run(&mut renderer, Filter::HueSaturation { hue: 0.0, saturation: 0.0, lightness: -1.0 });
    assert!(close(pixel(&black, 10, 10), [0, 0, 0, 255]));

    let poster = run(&mut renderer, Filter::Posterize { levels: 2 });
    assert!(close(pixel(&poster, 10, 10), [255, 0, 0, 255]));

    // Neutral settings change nothing at all.
    for neutral in [Filter::ALL[0], Filter::ALL[1], Filter::Sharpen { amount: 0.0 }] {
        let mut expected = Vec::new();
        two_tone(&mut renderer, layer);
        expected.extend(renderer.pixels().read_rect(layer, full()));
        renderer.commit_filter(layer, neutral);
        let after = renderer.pixels().read_rect(layer, full());
        assert!(after.iter().zip(&expected).all(|(a, e)| a.abs_diff(*e) <= 1), "{neutral:?}");
    }
}

#[test]
fn blur_sharpen_and_mosaic_move_colour_between_pixels() {
    use dp_core::Filter;
    let Some((_turn, document, mut renderer)) = setup() else { return };
    let layer = document.active();
    let mid = SIZE / 2;

    two_tone(&mut renderer, layer);
    renderer.commit_filter(layer, Filter::Blur { radius: 12.0 });
    let blurred = renderer.pixels().read_rect(layer, full());
    save("filter_blur.png", &blurred);
    // Far from the edge nothing changes; across it the two sides mix.
    assert!(close(pixel(&blurred, 20, 100), [200, 40, 40, 255]));
    assert!(close(pixel(&blurred, 236, 100), [0, 100, 0, 128]));
    let (left, right) = (pixel(&blurred, mid - 2, 100), pixel(&blurred, mid + 1, 100));
    assert!(left[3] < 255 && left[3] > 128 && left[1] > 40, "{left:?}");
    assert!(right[0] > 0 && right[3] > 128, "{right:?}");
    // Rows are all alike, so the vertical pass must not have changed them.
    assert_eq!(pixel(&blurred, mid - 2, 100), pixel(&blurred, mid - 2, 30));

    // Sharpening overshoots on each side of an edge and keeps alpha.
    two_tone(&mut renderer, layer);
    renderer.commit_filter(layer, Filter::Sharpen { amount: 1.0 });
    let sharp = renderer.pixels().read_rect(layer, full());
    assert_eq!(pixel(&sharp, mid - 1, 50), [255, 0, 80, 255]);
    assert!(close(pixel(&sharp, 20, 50), [200, 40, 40, 255]));
    assert_eq!(pixel(&sharp, mid, 50)[3], 128);

    // Mosaic: every pixel of a block has the block's colour.
    let mut pixels = solid([0, 0, 0, 0]);
    for (index, chunk) in pixels.chunks_exact_mut(4).enumerate() {
        let (x, y) = (index as u32 % SIZE, index as u32 / SIZE);
        chunk.copy_from_slice(&[(x % 256) as u8, (y % 256) as u8, 0, 255]);
    }
    renderer.pixels().write_rect(layer, full(), &pixels);
    renderer.commit_filter(layer, Filter::Mosaic { size: 16 });
    let mosaic = renderer.pixels().read_rect(layer, full());
    save("filter_mosaic.png", &mosaic);
    assert_eq!(pixel(&mosaic, 32, 48), pixel(&mosaic, 47, 63));
    assert_ne!(pixel(&mosaic, 47, 48), pixel(&mosaic, 48, 48));
    assert!(close(pixel(&mosaic, 40, 56), [40, 56, 0, 255]), "{:?}", pixel(&mosaic, 40, 56));
}

#[test]
fn filters_respect_the_selection_and_preview_without_committing() {
    use dp_core::Filter;
    let Some((_turn, document, mut renderer)) = setup() else { return };
    let layer = document.active();
    two_tone(&mut renderer, layer);
    let original = renderer.pixels().read_rect(layer, full());

    // A preview shows the filter in the composite and leaves the layer be.
    let shown = renderer.flatten_with(&document, Some((layer, dp_render::Preview::Filter(Filter::Invert))));
    assert!(close(pixel(&shown, 10, 10), [55, 215, 215, 255]));
    assert_eq!(renderer.pixels().read_rect(layer, full()), original);
    assert!(close(pixel(&renderer.flatten(&document), 10, 10), [200, 40, 40, 255]));

    // With a selection, only the selected part changes, blur included.
    let selection = Mask::from_rect(SIZE, SIZE, Rect::new(0, 0, SIZE, 64));
    renderer.set_selection(Some(&selection));
    renderer.commit_filter(layer, Filter::Invert);
    let pixels = renderer.pixels().read_rect(layer, full());
    assert!(close(pixel(&pixels, 10, 10), [55, 215, 215, 255]));
    assert_eq!(pixel(&pixels, 10, 100), [200, 40, 40, 255]);
    renderer.pixels().write_rect(layer, full(), &original);
    renderer.commit_filter(layer, Filter::Blur { radius: 10.0 });
    let pixels = renderer.pixels().read_rect(layer, full());
    assert_ne!(pixel(&pixels, SIZE / 2 - 2, 10), [200, 40, 40, 255]);
    assert_eq!(pixel(&pixels, SIZE / 2 - 2, 100), [200, 40, 40, 255]);
}

#[test]
fn textures_added_while_running_reach_the_brush() {
    let Some((_turn, document, mut renderer)) = setup() else { return };
    let layer = document.active();
    let dab = Dab::round(vec2(128.0, 128.0), 100.0, 1.0, 1.0);
    // Paint on the left half of the tip only. Registered after the renderer
    // was created, as happens when the user imports an image.
    let side = dp_brush::TEXTURE_SIDE;
    let half: Vec<u8> = (0..side * side).map(|index| if index % side < side / 2 { 255 } else { 0 }).collect();
    let id = dp_brush::register_texture("Mitad", dp_brush::TextureUse::Tip, half).unwrap();

    let pixels =
        stamp(&mut renderer, layer, dab, StrokeStyle { tip: dp_brush::BrushTip::Texture(id), ..BLUE });
    assert_eq!(pixel(&pixels, 80, 128), [0, 0, 255, 255]);
    assert_eq!(pixel(&pixels, 180, 128), [0, 0, 0, 0]);
}

#[test]
fn gradient_map_recolours_by_brightness() {
    use dp_core::{Filter, Gradient, GradientStop};
    let Some((_turn, document, mut renderer)) = setup() else { return };
    let layer = document.active();
    // Black, mid grey and white columns, and a half-transparent white one.
    let mut pixels = Vec::new();
    for _ in 0..SIZE {
        for x in 0..SIZE {
            pixels.extend_from_slice(match x * 4 / SIZE {
                0 => &[0, 0, 0, 255],
                1 => &[128, 128, 128, 255],
                2 => &[255, 255, 255, 255],
                _ => &[128, 128, 128, 128],
            });
        }
    }
    renderer.pixels().write_rect(layer, full(), &pixels);
    let stop = |position, color| GradientStop { position, color };
    let gradient =
        Gradient::new(&[stop(0.0, [0, 0, 100]), stop(0.5, [200, 0, 0]), stop(1.0, [255, 255, 0])]).unwrap();
    renderer.commit_filter(layer, Filter::GradientMap(gradient));
    let mapped = renderer.pixels().read_rect(layer, full());
    save("filter_gradient_map.png", &mapped);
    assert!(close(pixel(&mapped, 10, 10), [0, 0, 100, 255]));
    assert!(close(pixel(&mapped, 96, 10), [200, 0, 0, 255]), "{:?}", pixel(&mapped, 96, 10));
    assert!(close(pixel(&mapped, 160, 10), [255, 255, 0, 255]));
    // Transparency is kept: yellow at half strength.
    assert!(close(pixel(&mapped, 230, 10), [128, 128, 0, 128]), "{:?}", pixel(&mapped, 230, 10));

    // Black to white is a greyscale version, and another gradient right
    // after it takes effect.
    two_tone(&mut renderer, layer);
    renderer.commit_filter(layer, Filter::GradientMap(Gradient::GRAYSCALE));
    let gray = pixel(&renderer.pixels().read_rect(layer, full()), 10, 10);
    assert!(gray[0] == gray[1] && gray[1] == gray[2] && (80..=95).contains(&gray[0]), "{gray:?}");
}

#[test]
fn large_layers_travel_in_strips_intact() {
    // Big enough that a whole layer is more than one strip.
    const SIDE: u32 = 4200;
    let turn = GPU.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some((device, queue)) = device() else { return };
    let document = Document::new(SIDE, SIDE).unwrap();
    let mut renderer = CanvasRenderer::new(&device, &queue, CANVAS_FORMAT, &document);
    let layer = document.active();
    let bounds = Rect::from_size(SIDE, SIDE);
    // Every row and column distinct, so a strip out of place would show.
    let pixels: Vec<u8> = (0..SIDE * SIDE)
        .flat_map(|index| {
            let (x, y) = (index % SIDE, index / SIDE);
            [(x % 251) as u8, (y % 241) as u8, ((x + y) % 239) as u8, 255]
        })
        .collect();
    renderer.pixels().write_rect(layer, bounds, &pixels);
    assert!(renderer.pixels().read_rect(layer, bounds) == pixels);
    // A part that crosses the boundary between strips.
    let part = Rect::new(100, 3900, 50, 200);
    let read = renderer.pixels().read_rect(layer, part);
    let row = |y: u32| &pixels[((y * SIDE + 100) * 4) as usize..][..200];
    assert_eq!(&read[..200], row(3900));
    assert_eq!(&read[199 * 200..], row(4099));
    drop(turn);
}
