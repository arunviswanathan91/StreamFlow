//! Every plot as a picture: picked with the mouse, copied, exported in every format, pasted on a layout page.

use super::*;
use crate::ui::picture::{ask, Ask, Taken};
use crate::ui::plot_export::{picture_bytes, Format, Settings};

fn click(app: &mut App, ctx: &egui::Context, at: Pos2, shift: bool) {
    let m = egui::Modifiers { shift, ..Default::default() };
    let b = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: m };
    for e in [vec![egui::Event::PointerMoved(at)], vec![b(true)], vec![b(false)]] {
        let t = CLOCK.with(|c| {
            c.set(c.get().max(ctx.input(|i| i.time)) + 0.5); // never a double click
            c.get()
        });
        let input = egui::RawInput { screen_rect: Some(screen()), time: Some(t), events: e, modifiers: m, ..Default::default() };
        let _ = ctx.run(input, |c| app.show(c));
    }
}

/// Take every plot of the screen, as "Export all…" does.
fn all_plots(app: &mut App, ctx: &egui::Context) -> Taken {
    settle(app, ctx);
    app.pexp.taken = None;
    ask(ctx, Ask::All);
    frame(app, ctx);
    let t = app.pexp.taken.take().unwrap_or_else(|| panic!("{}: no plot can be exported; {}", app.module.label(), app.status));
    app.status.clear();
    t
}

fn ink(r: &crate::raster::Raster) -> usize {
    r.rgba.chunks_exact(4).filter(|p| p[3] > 0 && p[..3].iter().any(|c| *c < 215)).count()
}

/// Each plot of the screen becomes a file with something on it, in every format; returns their titles.
fn plots_export(app: &mut App, ctx: &egui::Context) -> Vec<String> {
    let t = all_plots(app, ctx);
    let module = app.module.label();
    for one in t.each() {
        let f = app.taken_figure(&one, one.width, 100.0).unwrap_or_else(|e| panic!("{module}, {}: {e}", one.title));
        assert!((f.width - one.width).abs() < 0.5 && f.height > 10.0, "{module}, {}: {} x {}", one.title, f.width, f.height);
        let r = crate::raster::rasterize(&f, 100.0, false).unwrap();
        assert!(ink(&r) > 30, "{module}, {}: an empty picture", one.title);
        for format in Format::ALL {
            let set = Settings { format, dpi: 100.0, transparent: false, ..Settings::default() };
            let b = picture_bytes(&f, Some(&r), &set, &one.title).unwrap_or_else(|e| panic!("{module}, {}, {}: {e}", one.title, format.short()));
            assert!(b.len() > 200, "{module}, {}, {}", one.title, format.short());
        }
    }
    let whole = app.taken_figure(&t, t.width, 100.0).unwrap();
    assert!(ink(&crate::raster::rasterize(&whole, 60.0, false).unwrap()) > 30);
    t.each().into_iter().map(|t| t.title).collect()
}

#[test]
fn every_format_opens_again_at_its_size_colours_and_resolution() {
    use crate::figure::{Figure, Item};
    let mut f = Figure::new(72.0, 36.0);
    f.push(Item::Rect { x: 0.0, y: 0.0, w: 36.0, h: 36.0, fill: Some([200, 30, 40, 255]), stroke: None });
    for transparent in [false, true] {
        let set = |format| Settings { format, dpi: 300.0, transparent, ..Settings::default() };
        let right = if transparent { [0, 0, 0, 0] } else { [255, 255, 255, 255] };
        let near = |p: &[u8], what: &str, x: usize| {
            let want = if x < 150 { [200, 30, 40, 255] } else { right };
            let a = if p.len() > 3 { p[3] } else { 255 };
            assert!(a == want[3] && (a == 0 || p[..3] == want[..3]), "{what} at {x}: {p:?}, not {want:?}");
        };
        // TIFF, read by the tiff library
        let b = picture_bytes(&f, None, &set(Format::Tiff), "t").unwrap();
        let mut d = tiff::decoder::Decoder::new(std::io::Cursor::new(&b)).unwrap();
        assert_eq!(d.dimensions().unwrap(), (300, 150));
        let n = if transparent { 4 } else { 3 };
        assert_eq!(d.get_tag_u32_vec(tiff::tags::Tag::XResolution).unwrap(), [30_000, 100]);
        assert_eq!(d.get_tag_u32(tiff::tags::Tag::ResolutionUnit).unwrap(), 2, "inches");
        let tiff::decoder::DecodingResult::U8(px) = d.read_image().unwrap() else { panic!("8 bits") };
        assert_eq!(px.len(), 300 * 150 * n);
        for x in [10, 290] {
            near(&px[(75 * 300 + x) * n..][..n], "TIFF", x);
        }
        // WebP, read by its library
        let b = picture_bytes(&f, None, &set(Format::Webp), "t").unwrap();
        let mut d = image_webp::WebPDecoder::new(std::io::Cursor::new(&b)).unwrap();
        assert_eq!(d.dimensions(), (300, 150));
        let n = if d.has_alpha() { 4 } else { 3 };
        assert_eq!(d.has_alpha(), transparent);
        let mut px = vec![0; d.output_buffer_size().unwrap()];
        d.read_image(&mut px).unwrap();
        for x in [10, 290] {
            near(&px[(75 * 300 + x) * n..][..n], "WebP", x);
        }
        let exif = d.exif_metadata().unwrap().expect("the resolution is recorded");
        assert!(exif.starts_with(b"II*\0") && exif.windows(8).any(|w| w == [30_000u32.to_le_bytes(), 100u32.to_le_bytes()].concat()));
        // SVG: paper only when it is wanted
        let svg = String::from_utf8(picture_bytes(&f, None, &set(Format::Svg), "t").unwrap()).unwrap();
        assert!(svg.starts_with("<svg") || svg.starts_with("<?xml"));
        assert_eq!(svg.matches("<rect").count(), if transparent { 1 } else { 2 }, "{svg}");
    }
    assert_eq!(Format::of_path(std::path::Path::new("a.TIF")), Some(Format::Tiff));
    assert_eq!(Format::of_path(std::path::Path::new("a.doc")), None);
    let wide = crate::raster::Raster { width: 20_000, height: 1, rgba: vec![255; 80_000] };
    assert!(crate::raster::to_webp(&wide, 300.0).unwrap_err().contains("TIFF"), "says what to do instead");
}

#[test]
fn a_click_picks_a_graph_and_ctrl_c_copies_it_as_the_chosen_format() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (w, plot) = ready_tab(&mut app, &ctx);
    app.session.selected = None;
    // nothing picked yet: the plotted population, as before
    pointer(&mut app, &ctx, vec![egui::Event::Copy]);
    assert!(app.pic.copied.is_none());
    app.session.selected = None;
    click(&mut app, &ctx, plot.center(), false);
    assert_eq!(app.pic.picked, [graph::graph_key(w)]);
    app.session.selected = None;
    app.set_picture_format(Format::Tiff, 200.0);
    pointer(&mut app, &ctx, vec![egui::Event::Copy]);
    let c = app.pic.copied.clone().unwrap_or_else(|| panic!("{}", app.status));
    assert!(app.status.contains("TIFF") && app.status.contains("200 dpi"), "{}", app.status);
    assert!((c.px.0 as f32 / 200.0 * 72.0 - c.size.0).abs() < 1.0, "{:?} on {:?}", c.px, c.size);
    assert!(c.rgb.chunks_exact(3).filter(|p| p[0] < 200).count() > 1000, "the events are in the picture");
    // a gate that is selected still goes first
    let g = app.session.commit_shape(w, &Shape::Rect { x0: 0.0, x1: 1e5, y0: 0.0, y1: 5e4 }, "Cells").unwrap();
    app.session.selected = Some((0, g));
    app.pic.copied = None;
    settle(&mut app, &ctx);
    pointer(&mut app, &ctx, vec![egui::Event::Copy]);
    assert!(app.ws.gate_clip.is_some() && app.pic.copied.is_none());
}

fn annexin(ctx: &egui::Context) -> Option<App> {
    let base = sf_fcs::test_assets().join("fcs");
    let files = [base.join("dual stain/annexin alone.fcs"), base.join("single stain/single-stain-pe.fcs")];
    if !files.iter().all(|f| f.is_file()) {
        eprintln!("SKIPPED: fixtures missing");
        return None;
    }
    let mut app = App::new();
    app.load_files(&files);
    settle(&mut app, ctx);
    Some(app)
}

#[test]
fn cell_cycle_proliferation_and_apoptosis_plots_can_be_picked_copied_and_exported() {
    let ctx = egui::Context::default();
    let Some(mut app) = annexin(&ctx) else { return };
    for m in [Module::Apoptosis, Module::CellCycle, Module::Proliferation] {
        app.set_module(m);
        app.ana.sample = usize::from(m != Module::Apoptosis);
        settle(&mut app, &ctx);
        match m {
            Module::Apoptosis => app.run_apoptosis(),
            Module::CellCycle => app.run_cell_cycle(),
            _ => {
                app.ana.prolif_channel = "PI-A".into();
                app.run_proliferation()
            }
        }
        let titles = plots_export(&mut app, &ctx);
        // pick one with the mouse and copy it
        let at = app.pic.seen.last().expect("a plot on the screen").1.center();
        app.pic.copied = None;
        app.session.selected = None;
        click(&mut app, &ctx, at, false);
        assert_eq!(app.pic.picked.len(), 1, "{}: {titles:?}", m.label());
        pointer(&mut app, &ctx, vec![egui::Event::Copy]);
        assert!(app.pic.copied.is_some(), "{}: {}", m.label(), app.status);
        pointer(&mut app, &ctx, vec![key(egui::Key::Escape, false, false)]);
        assert!(app.pic.picked.is_empty(), "Esc lets go");
    }
}

/// One gate on every sample.
fn gate_all(app: &mut App, ctx: &egui::Context) {
    let chans = app.session.sample(0).channels.clone();
    let max = |app: &mut App, c: &str| sf_core::stats::percentile(&app.session.population_values(0, GateTree::ROOT, c).unwrap(), 50.0);
    let (x, y) = (chans[0].clone(), chans[1].clone());
    let (a, b) = (max(app, &x), max(app, &y));
    for s in 0..app.session.samples().len() {
        let g = Gate::rectangle(&x, &y, -1e9, a, -1e9, b).unwrap();
        app.session.paste_gate(s, GateTree::ROOT, g, "Low").unwrap();
    }
    settle(app, ctx);
}

#[test]
fn comparison_kinetics_cross_sample_and_layout_plots_can_be_exported() {
    let Some(mut app) = multi_stain_app(6) else { return };
    let ctx = egui::Context::default();
    app.set_module(Module::StatsComparison);
    settle(&mut app, &ctx);
    for i in 0..6 {
        app.cmp.groups[i] = if i < 3 { "A".into() } else { "B".into() };
    }
    app.cmp.metric = crate::stats_table::Metric::COMMON.iter().position(|m| *m == crate::stats_table::Metric::Median).unwrap();
    app.run_comparison();
    plots_export(&mut app, &ctx);
    app.set_module(Module::Kinetic);
    settle(&mut app, &ctx);
    app.run_kinetics();
    plots_export(&mut app, &ctx);
    gate_all(&mut app, &ctx);
    app.set_module(Module::CrossSample);
    settle(&mut app, &ctx);
    app.run_cross_sample();
    plots_export(&mut app, &ctx);
    app.set_module(Module::Scatter3d);
    plots_export(&mut app, &ctx);
}

#[test]
fn quality_control_charts_can_be_exported() {
    let ctx = egui::Context::default();
    let mut app = qc_run_app(&["a.fcs", "b.fcs"]);
    until_idle(&mut app, &ctx);
    let titles = plots_export(&mut app, &ctx);
    assert!(!titles.is_empty());
}

/// Two samples with a map and clusters.
fn clustered(ctx: &egui::Context) -> App {
    let mut app = marker_app();
    app.set_module(Module::DimReduction);
    settle(&mut app, ctx);
    app.disc.per_sample = 500;
    app.disc_run_embedding();
    wait_for(&mut app, ctx, "the embedding", |a| a.disc.emb.is_some());
    app.disc_run_clustering();
    wait_for(&mut app, ctx, "the clustering", |a| a.disc.clus.is_some());
    app
}

#[test]
fn maps_and_cluster_lists_can_be_exported_and_the_cluster_figure_answers_the_mouse() {
    let ctx = egui::Context::default();
    let mut app = clustered(&ctx);
    let has = |t: &[String], s: &str| assert!(t.iter().any(|x| x.contains(s)), "{s} in {t:?}");
    has(&plots_export(&mut app, &ctx), "Map");
    app.set_module(Module::Clustering);
    let t = plots_export(&mut app, &ctx);
    has(&t, "Map");
    has(&t, "Clusters");
    app.disc.split = crate::map_split::SplitBy::Sample;
    let t = plots_export(&mut app, &ctx);
    has(&t, "a");
    ask(&ctx, Ask::Export("split map".into()));
    frame(&mut app, &ctx);
    let split = app.pexp.taken.take().expect("the split map");
    assert!(app.taken_figure(&split, split.width, 100.0).unwrap().texts().len() > 3);
    app.disc.split = crate::map_split::SplitBy::Off;

    // the figure: the map, the grid, two samples, four markers
    app.show_cluster_figure(true);
    let t = plots_export(&mut app, &ctx);
    assert_eq!(t.len(), 2 + 2 + 4, "{t:?}");
    let f = app.cluster_figure().unwrap();
    let k = app.disc.clus.as_ref().unwrap().n_clusters;
    assert_eq!(f.order.len(), k);
    // the shares are those the list gives
    for c in 0..k {
        for (s, v) in app.cluster_share(&[c], crate::embed::Scope::Embedded).iter().enumerate() {
            let (n, of) = v.1.unwrap();
            assert!((f.share[c][s] - 100.0 * n as f64 / of as f64).abs() < 1e-9);
        }
    }
    let at = |app: &App, part: &str| app.pic.seen.iter().find(|m| m.0.contains(part)).unwrap_or_else(|| panic!("{part}: {:?}", app.pic.seen)).1;
    settle(&mut app, &ctx);
    // a click on the first row of the grid keeps that cluster; the arrow keys go down the tree
    let grid = at(&app, "Grid");
    let row = |j: usize| grid.min + egui::vec2(100.0, crate::cluster_figure::HEAD + crate::cluster_figure::ROW * (j as f32 + 0.5));
    click(&mut app, &ctx, row(0), false);
    assert_eq!(app.disc.look.on(), [f.order[0]]);
    pointer(&mut app, &ctx, vec![key(egui::Key::ArrowDown, false, false)]);
    assert_eq!(app.disc.look.on(), [f.order[1]]);
    click(&mut app, &ctx, row(1), false);
    assert!(app.disc.look.on().is_empty(), "a second click lets go");
    // a name on the map picks its cluster
    let map = at(&app, "Map");
    let p = f.places(map.width())[0];
    click(&mut app, &ctx, map.min + egui::vec2(p.from.0, p.from.1), false);
    assert_eq!(app.disc.look.on(), [p.cluster]);
    pointer(&mut app, &ctx, vec![key(egui::Key::Escape, false, false)]);
    // a click on a marker's name colours the large map by it, a second one gives the clusters back
    let (w, _) = f.grid_size(1e4);
    assert!(w > 0.0);
    let name = (0..400).map(|x| grid.min + egui::vec2(x as f32, 30.0)).find(|p| f.grid_at(grid.width(), p.x - grid.left(), 30.0).1 == Some(f.marker_order[0])).unwrap() + egui::vec2(4.0, 0.0);
    click(&mut app, &ctx, name, false);
    assert_eq!(app.disc.figure.marker, Some(f.marker_order[0]));
    click(&mut app, &ctx, name, false);
    assert_eq!(app.disc.figure.marker, None);
    // several at once: Shift+click, then one file each
    click(&mut app, &ctx, grid.min + egui::vec2(20.0, 5.0), false);
    click(&mut app, &ctx, map.min + egui::vec2(3.0, 3.0), true);
    assert_eq!(app.pic.picked.len(), 2);
    ask(&ctx, Ask::Export(String::new()));
    frame(&mut app, &ctx);
    let t = app.pexp.taken.clone().expect("the export editor opened");
    assert_eq!(t.count(), 2);
    settle(&mut app, &ctx); // the editor draws its preview
    let dir = std::env::temp_dir().join(format!("sf-each-{}", crate::assist::bridge::new_token()));
    std::fs::create_dir_all(&dir).unwrap();
    let set = Settings { format: Format::Webp, dpi: 96.0, width_pt: t.width, height_pt: t.height, ..Settings::default() };
    assert_eq!(app.save_each(&t, &set, &dir), Ok(2));
    assert_eq!(app.save_each(&t, &set, &dir), Ok(2), "a second time beside the first, nothing replaced");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 4);
    // the same figure for an agent
    let path = dir.join("clusters.svg");
    app.set_headless();
    let out = app.run_tool("export_map", &sf_core::json::Json::parse(&format!(r#"{{"path":{:?},"picture":"cluster_figure"}}"#, path.display().to_string())).unwrap());
    assert!(!out.is_error, "{}", out.text);
    let svg = std::fs::read_to_string(&path).unwrap();
    for m in &f.markers {
        assert!(svg.contains(m.as_str()), "{m}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_copied_plot_is_pasted_on_the_layout_page_moved_saved_and_deleted() {
    let ctx = egui::Context::default();
    let mut app = app_with_sample();
    let (_, plot) = ready_tab(&mut app, &ctx);
    click(&mut app, &ctx, plot.center(), false);
    app.session.selected = None;
    pointer(&mut app, &ctx, vec![egui::Event::Copy]);
    let c = app.pic.copied.clone().unwrap_or_else(|| panic!("{}", app.status));
    app.lay.tab = crate::ui::layout_view::LayTab::Editor;
    app.set_module(Module::Layout);
    settle(&mut app, &ctx);
    // with a picture on the clipboard only the V key going up is heard
    let up = egui::Event::Key { key: egui::Key::V, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::COMMAND };
    pointer(&mut app, &ctx, vec![up.clone()]);
    assert_eq!(app.lay.ed.doc.pictures.len(), 1, "{}", app.status);
    // the letter V typed on the page pastes nothing
    pointer(&mut app, &ctx, vec![key(egui::Key::V, false, false)]);
    pointer(&mut app, &ctx, vec![up]);
    assert_eq!(app.lay.ed.doc.pictures.len(), 1);
    let p = app.lay.ed.doc.pictures[0].clone();
    assert!((p.w / p.h - c.size.0 / c.size.1).abs() < 0.01, "its shape is kept");
    let page = app.lay.ed.doc.page();
    assert!(p.x >= 0.0 && p.x + p.w <= page.width && p.y >= 0.0 && p.y + p.h <= page.height, "on the page");
    settle(&mut app, &ctx);
    // drag it
    let (rect, scale) = app.lay.ed.canvas.unwrap();
    let mid = rect.min + egui::vec2((p.x + p.w / 2.0) * scale, (p.y + p.h / 2.0) * scale);
    drag(&mut app, &ctx, mid, mid + egui::vec2(20.0, 10.0));
    let q = app.lay.ed.doc.pictures[0].clone();
    assert!(q.x > p.x + 2.0 && q.y > p.y + 1.0 && q.w == p.w, "{} {} to {} {}", p.x, p.y, q.x, q.y);
    // it is saved with the layout, pixel for pixel, and printed
    let text = app.lay.ed.doc.to_json().write();
    let back = crate::layout_doc::LayoutDoc::from_json(&sf_core::json::Json::parse(&text).unwrap()).unwrap();
    assert_eq!(back.pictures[0].rgb, q.rgb);
    assert_eq!(back, app.lay.ed.doc);
    let (fig, _) = crate::layout_render::render_page(&mut app.session, &back, None, &Default::default(), 1, 1);
    assert!(ink(&crate::raster::rasterize(&fig, 72.0, false).unwrap()) > 200);
    // Ctrl+C on the page takes the picture that is selected
    app.pic.copied = None;
    pointer(&mut app, &ctx, vec![egui::Event::Copy]);
    let again = app.pic.copied.clone().unwrap();
    assert!((again.size.0 - q.w).abs() < 0.5, "{:?}", again.size);
    pointer(&mut app, &ctx, vec![key(egui::Key::Delete, false, false)]);
    assert!(app.lay.ed.doc.pictures.is_empty());
    pointer(&mut app, &ctx, vec![key(egui::Key::Z, true, false)]);
    assert_eq!(app.lay.ed.doc.pictures.len(), 1, "Ctrl+Z brings it back");
}

#[test]
fn a_plot_in_the_dark_theme_is_exported_on_white_paper_with_dark_ink() {
    let ctx = egui::Context::default();
    let Some(mut app) = multi_stain_app(4) else { return };
    gate_all(&mut app, &ctx);
    app.set_module(Module::CrossSample);
    settle(&mut app, &ctx);
    app.run_cross_sample();
    crate::ui::theme::apply(&ctx, true);
    let t = all_plots(&mut app, &ctx);
    let f = app.taken_figure(&t, t.width, 72.0).unwrap();
    crate::ui::theme::apply(&ctx, false);
    let r = crate::raster::rasterize(&f, 72.0, false).unwrap();
    let white = r.rgba.chunks_exact(4).filter(|p| p[..3] == [255; 3]).count();
    assert!(white * 10 > r.rgba.len() / 4, "{white} of {} pixels are paper", r.rgba.len() / 4);
    assert!(ink(&r) > 30);
}

/// A pale colour mixed on a white screen and the same colour in a saved file differ by a rounding at most, both ways.
#[test]
fn see_through_colours_look_the_same_on_the_screen_and_in_a_file() {
    let on_screen = |c: egui::Color32| [c.r(), c.g(), c.b()].map(|v| (v as i32 + 255 - c.a() as i32).min(255));
    let in_file = |c: [u8; 4]| [c[0], c[1], c[2]].map(|v| ((v as f32 * c[3] as f32 + 255.0 * (255.0 - c[3] as f32)) / 255.0).round() as i32);
    for c in [[0, 158, 140, 90], [230, 190, 40, 60], [122, 31, 74, 200], [0, 180, 216, 255], [255, 255, 255, 128]] {
        let s = super::layout_view::color(c);
        assert!(on_screen(s).iter().zip(in_file(c)).all(|(a, b)| (a - b).abs() <= 1), "{c:?}");
        assert!(on_screen(s).iter().zip(in_file(super::picture::straight(s))).all(|(a, b)| (a - b).abs() <= 2), "{c:?} copied");
        let e = egui::Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]);
        assert!(on_screen(e).iter().zip(in_file(super::picture::straight(e))).all(|(a, b)| (a - b).abs() <= 2), "{c:?} painted by egui");
    }
}
