//! The layer list, its brush tools and external programs, for the Photo tab.
use super::*;
use crate::grade::Adj;
use crate::layers::{Layer, LayerKind, SHAPES};
use crate::model::{BLENDS, Text, hex};
use crate::photo::Edit;
use crate::tools::Tool as Program;

#[derive(Clone, Copy, PartialEq)]
pub enum Act { Move, Paint, Erase, Hide, Reveal }
pub struct Brush { pub size: f32, pub soft: f32, pub color: [u8; 3] }
impl Default for Brush { fn default() -> Self { Brush { size: 30.0, soft: 40.0, color: [224, 178, 90] } } }
/// What the panel wants the tab to do.
pub enum Want { PickImage, Run(Program) }

pub fn colour(ui: &mut Ui, c: &mut String) { let mut v = hex(c); if ui.color_edit_button_srgb(&mut v).changed() { *c = format!("#{:02x}{:02x}{:02x}", v[0], v[1], v[2]); } }

pub fn panel(ui: &mut Ui, e: &mut Edit, on: &mut Option<(usize, Act)>, b: &mut Brush) -> Option<Want> {
    let mut want = None;
    let add = |e: &mut Edit, on: &mut Option<(usize, Act)>, name: &str, kind: LayerKind, act| { let i = on.map_or(e.layers.len(), |o| (o.0 + 1).min(e.layers.len())); e.layers.insert(i, Layer { name: tr(name).into(), kind, ..Default::default() }); *on = Some((i, act)); };
    ui.horizontal_wrapped(|ui| {
        if ui.button(tr("+ Paint")).clicked() { add(e, on, "Paint", LayerKind::Paint { strokes: vec![] }, Act::Paint); }
        if ui.button(tr("+ Text")).clicked() { add(e, on, "Text", LayerKind::Text { text: Text { s: tr("Your text").into(), ..Default::default() } }, Act::Move); }
        if ui.button(tr("+ Shape")).clicked() { add(e, on, "Shape", LayerKind::Shape { shape: "rect".into(), w: 0.3, h: 0.2, color: "#e0b25a".into() }, Act::Move); }
        if ui.button(tr("+ Adjust")).clicked() { add(e, on, "Adjust", LayerKind::Adjust { adj: Box::default() }, Act::Hide); }
        if ui.button(tr("+ Picture")).clicked() { want = Some(Want::PickImage); }
    });
    let (mut swap, mut gone, mut copy) = (None, None, None);
    for i in (0..e.layers.len()).rev() {
        let sel = on.is_some_and(|o| o.0 == i);
        let l = &mut e.layers[i];
        ui.push_id(("layer", i), |ui| ui.horizontal(|ui| {
            let mut show = !l.hide;
            if ui.checkbox(&mut show, "").on_hover_text(tr("Show")).changed() { l.hide = !show; }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().button_padding.x = 5.0;
                ui.spacing_mut().item_spacing.x = 3.0;
                if ui.button("×").on_hover_text(tr("Delete")).clicked() { gone = Some(i); }
                if ui.button("+").on_hover_text(tr("Duplicate")).clicked() { copy = Some(i); }
                if ui.button("↓").on_hover_text(tr("Move down")).clicked() && i > 0 { swap = Some((i, i - 1)); }
                if ui.button("↑").on_hover_text(tr("Move up")).clicked() { swap = Some((i, i + 1)); }
                let w = ui.available_width();
                if ui.add_sized([w, 22.0], egui::Button::selectable(sel, l.name.as_str()).truncate()).clicked() { *on = if sel { None } else { Some((i, if matches!(l.kind, LayerKind::Paint { .. }) { Act::Paint } else { Act::Move })) }; }
            });
        }));
    }
    if let Some((a, z)) = swap.filter(|s| s.1 < e.layers.len()) { e.layers.swap(a, z); if let Some(o) = on { if o.0 == a { o.0 = z; } else if o.0 == z { o.0 = a; } } }
    if let Some(i) = copy { let l = e.layers[i].clone(); e.layers.insert(i + 1, l); *on = Some((i + 1, Act::Move)); }
    if let Some(i) = gone { e.layers.remove(i); *on = None; }
    let Some((i, act)) = on.as_mut() else { return want };
    let Some(l) = e.layers.get_mut(*i) else { *on = None; return want };
    ui.separator();
    ui.add(egui::TextEdit::singleline(&mut l.name).desired_width(f32::INFINITY));
    let painting = matches!(l.kind, LayerKind::Paint { .. });
    let mut acts = vec![];
    if painting { acts.extend([(Act::Paint, "Brush"), (Act::Erase, "Eraser")]); } else if !matches!(l.kind, LayerKind::Adjust { .. }) { acts.push((Act::Move, "Move")); }
    acts.extend([(Act::Hide, "Mask: hide"), (Act::Reveal, "Mask: show")]);
    segmented(ui, act, &acts);
    if *act != Act::Move {
        slider32(ui, "Size", &mut b.size, 1.0, 300.0, 30.0); slider32(ui, "Softness", &mut b.soft, 0.0, 100.0, 40.0);
        if *act == Act::Paint { ui.horizontal(|ui| { ui.label(tr("Colour")); ui.color_edit_button_srgb(&mut b.color); }); }
    }
    if !l.mask.is_empty() && ui.button(tr("Clear mask")).clicked() { l.mask.clear(); }
    slider32(ui, "Opacity", &mut l.opacity, 0.0, 100.0, 100.0);
    ui.horizontal_wrapped(|ui| for m in BLENDS { if ui.selectable_label(l.blend == *m, *m).clicked() { l.blend = m.to_string(); } });
    if !painting && !matches!(l.kind, LayerKind::Adjust { .. }) { slider32(ui, "Scale", &mut l.scale, 1.0, 400.0, 100.0); slider32(ui, "Rotation", &mut l.rot, -180.0, 180.0, 0.0); }
    match &mut l.kind {
        LayerKind::Text { text } => video_tab::text_ui(ui, text, false),
        LayerKind::Shape { shape, w, h, color } => {
            ui.horizontal_wrapped(|ui| for s in SHAPES { if ui.selectable_label(shape == s, tr(shape_name(s))).clicked() { *shape = s.into(); } });
            for (n, v) in [("Width", w), ("Height", h)] { let mut p = *v * 100.0; if slider32(ui, n, &mut p, 1.0, 150.0, 20.0) { *v = p / 100.0; } }
            ui.horizontal(|ui| { ui.label(tr("Colour")); colour(ui, color); });
        }
        LayerKind::Adjust { adj } => adjust(ui, adj),
        _ => {}
    }
    want
}
pub fn shape_name(s: &str) -> &'static str { match s { "ellipse" => "Ellipse", "triangle" => "Triangle", "star" => "Star", "line" => "Line", _ => "Rectangle" } }
fn adjust(ui: &mut Ui, a: &mut Adj) { photo_tab::light(ui, a); photo_tab::colour(ui, a); }

/// The list of outside programs. `new` holds the form for adding one.
pub fn programs(ui: &mut Ui, list: &mut Vec<Program>, new: &mut Program, filters_only: bool) -> Option<Program> {
    let (mut run, mut gone) = (None, None);
    if !list.iter().any(|t| !filters_only || t.filter()) { ui.label(tr("No other programs found. Add one below.")); }
    for (i, t) in list.iter().enumerate().filter(|(_, t)| !filters_only || t.filter()) {
        ui.horizontal(|ui| { let w = ui.available_width() - 32.0; if ui.add_sized([w, 24.0], egui::Button::new(t.name.as_str()).truncate()).on_hover_text(t.command.as_str()).clicked() { run = Some(t.clone()); } if ui.button("×").clicked() { gone = Some(i); } });
    }
    if let Some(i) = gone { list.remove(i); crate::tools::save(list); }
    egui::CollapsingHeader::new(tr("Add a program")).show(ui, |ui| {
        ui.add(egui::TextEdit::singleline(&mut new.name).hint_text(tr("Name")).desired_width(f32::INFINITY));
        ui.add(egui::TextEdit::singleline(&mut new.command).hint_text("magick {in} -negate {out}").desired_width(f32::INFINITY));
        ui.label(RichText::new(tr("{in} is the picture Coffee sends. With {out}, Coffee waits for the result. Without it, Coffee updates each time the program saves.")).small());
        let ok = !new.name.trim().is_empty() && new.command.contains("{in}");
        if ui.add_enabled(ok, egui::Button::new(tr("Add"))).clicked() { list.push(std::mem::replace(new, Program { name: String::new(), command: String::new() })); crate::tools::save(list); }
        if ui.button(tr("Look for programs again")).clicked() { for t in crate::tools::found() { if !list.iter().any(|o| o.name == t.name) { list.push(t); } } crate::tools::save(list); }
    });
    run
}
