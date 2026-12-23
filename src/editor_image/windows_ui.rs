use crate::config::ImageFormat;
use crate::editor_image::{Color as EditorColor, EditorDocument, Padding, Point, RectF, Shape};
use crate::geometry::Rect;
use crate::image_buffer::ImageBuffer;
use eframe::egui;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Select,
    Line,
    Arrow,
    Rectangle,
    Ellipse,
    Pen,
    Highlighter,
    Text,
    Number,
    Blur,
    Pixelate,
    Crop,
}

pub struct ImageEditorApp {
    base: ImageBuffer,
    document: EditorDocument,
    texture: Option<egui::TextureHandle>,
    tool: Tool,
    color: [u8; 3],
    thickness: f32,
    filled: bool,
    text: String,
    text_background: bool,
    drag_start: Option<Point>,
    drag_current: Option<Point>,
    pen_points: Vec<Point>,
    zoom: f32,
    pan: egui::Vec2,
    format: ImageFormat,
    jpeg_quality: u8,
    webp_lossless: bool,
    output_path: String,
    status: String,
    pub cleanup: Option<crate::handoff::HandoffCleanup>,
    copy_callback: fn(&ImageBuffer) -> Result<(), String>,
}

impl ImageEditorApp {
    pub fn new(
        base: ImageBuffer,
        source_path: Option<PathBuf>,
        cleanup: Option<crate::handoff::HandoffCleanup>,
        copy_callback: fn(&ImageBuffer) -> Result<(), String>,
    ) -> Self {
        let document = EditorDocument::new(base.width, base.height);
        let output_path = source_path
            .map(|path| {
                let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                path.with_file_name(format!("{stem}-edited.png"))
                    .display()
                    .to_string()
            })
            .unwrap_or_else(|| "luke-capture-edited.png".to_string());
        Self {
            base,
            document,
            texture: None,
            tool: Tool::Arrow,
            color: [239, 68, 68],
            thickness: 4.0,
            filled: false,
            text: "Teks".to_string(),
            text_background: true,
            drag_start: None,
            drag_current: None,
            pen_points: Vec::new(),
            zoom: 1.0,
            pan: egui::Vec2::ZERO,
            format: ImageFormat::Png,
            jpeg_quality: 92,
            webp_lossless: true,
            output_path,
            status: "Siap".to_string(),
            cleanup,
            copy_callback,
        }
    }

    fn editor_color(&self) -> EditorColor {
        EditorColor::rgb(self.color[0], self.color[1], self.color[2])
    }

    fn rendered(&self) -> Result<ImageBuffer, String> {
        self.document
            .render(&self.base)
            .map_err(|error| error.to_string())
    }

    fn export(&mut self) {
        match self.rendered().and_then(|image| {
            image
                .encode_to_vec(self.format, self.jpeg_quality, self.webp_lossless)
                .map_err(|error| error.to_string())
        }) {
            Ok(bytes) => {
                let mut path = PathBuf::from(&self.output_path);
                path.set_extension(self.format.extension());
                match std::fs::write(&path, &bytes) {
                    Ok(()) => {
                        self.status =
                            format!("Tersimpan {} ({} KB)", path.display(), bytes.len() / 1024)
                    }
                    Err(error) => self.status = format!("Gagal menyimpan: {error}"),
                }
            }
            Err(error) => self.status = error,
        }
    }

    fn tool_button(&mut self, ui: &mut egui::Ui, tool: Tool, label: &str) {
        let selected = self.tool == tool;
        let (rect, response) = ui.allocate_exact_size(egui::vec2(38.0, 34.0), egui::Sense::click());
        let painter = ui.painter();
        let bg = if selected {
            ui.visuals().selection.bg_fill
        } else if response.hovered() {
            ui.visuals().widgets.hovered.bg_fill
        } else {
            ui.visuals().widgets.inactive.bg_fill
        };
        painter.rect_filled(rect, 5.0, bg);
        let stroke = egui::Stroke::new(2.0, ui.visuals().text_color());
        let c = rect.center();
        match tool {
            Tool::Select => {
                painter.line_segment(
                    [c + egui::vec2(-7.0, -10.0), c + egui::vec2(8.0, 6.0)],
                    stroke,
                );
                painter.line_segment(
                    [c + egui::vec2(-7.0, -10.0), c + egui::vec2(-7.0, 9.0)],
                    stroke,
                );
            }
            Tool::Line => {
                painter.line_segment(
                    [c + egui::vec2(-10.0, 8.0), c + egui::vec2(10.0, -8.0)],
                    stroke,
                );
            }
            Tool::Arrow => {
                painter.arrow(c + egui::vec2(-10.0, 8.0), egui::vec2(18.0, -16.0), stroke);
            }
            Tool::Rectangle | Tool::Crop => {
                painter.rect_stroke(
                    egui::Rect::from_center_size(c, egui::vec2(20.0, 15.0)),
                    1.0,
                    stroke,
                    egui::StrokeKind::Outside,
                );
            }
            Tool::Ellipse => {
                painter.circle_stroke(c, 9.0, stroke);
            }
            Tool::Pen | Tool::Highlighter => {
                painter.line_segment(
                    [c + egui::vec2(-9.0, 8.0), c + egui::vec2(-2.0, -6.0)],
                    stroke,
                );
                painter.line_segment(
                    [c + egui::vec2(-2.0, -6.0), c + egui::vec2(9.0, 7.0)],
                    stroke,
                );
            }
            Tool::Text => {
                painter.line_segment(
                    [c + egui::vec2(-9.0, -9.0), c + egui::vec2(9.0, -9.0)],
                    stroke,
                );
                painter.line_segment(
                    [c + egui::vec2(0.0, -9.0), c + egui::vec2(0.0, 10.0)],
                    stroke,
                );
            }
            Tool::Number => {
                painter.circle_stroke(c, 10.0, stroke);
                painter.circle_filled(c, 2.5, ui.visuals().text_color());
            }
            Tool::Blur | Tool::Pixelate => {
                for x in -1..=1 {
                    for y in -1..=1 {
                        painter.rect_filled(
                            egui::Rect::from_center_size(
                                c + egui::vec2(x as f32 * 7.0, y as f32 * 7.0),
                                egui::vec2(5.0, 5.0),
                            ),
                            0.0,
                            ui.visuals().text_color(),
                        );
                    }
                }
            }
        }
        if response.on_hover_text(label).clicked() {
            self.tool = tool;
        }
    }

    fn finish_drag(&mut self, start: Point, end: Point) {
        let color = self.editor_color();
        let rect = RectF::from_corners(start, end);
        match self.tool {
            Tool::Line => {
                self.document.add_object(
                    Shape::Line {
                        from: start,
                        to: end,
                    },
                    color,
                    self.thickness,
                );
            }
            Tool::Arrow => {
                self.document.add_object(
                    Shape::Arrow {
                        from: start,
                        to: end,
                    },
                    color,
                    self.thickness,
                );
            }
            Tool::Rectangle => {
                self.document.add_object(
                    Shape::Rectangle {
                        rect,
                        filled: self.filled,
                    },
                    color,
                    self.thickness,
                );
            }
            Tool::Ellipse => {
                self.document.add_object(
                    Shape::Ellipse {
                        rect,
                        filled: self.filled,
                    },
                    color,
                    self.thickness,
                );
            }
            Tool::Blur => {
                self.document
                    .add_object(Shape::Blur { rect, radius: 12 }, color, self.thickness);
            }
            Tool::Pixelate => {
                self.document.add_object(
                    Shape::Pixelate {
                        rect,
                        block_size: 14,
                    },
                    color,
                    self.thickness,
                );
            }
            Tool::Crop => {
                self.document.set_crop(Some(Rect::new(
                    rect.x.max(0.0) as i32,
                    rect.y.max(0.0) as i32,
                    rect.width.max(1.0) as u32,
                    rect.height.max(1.0) as u32,
                )));
                self.texture = None;
            }
            Tool::Pen => {
                if self.pen_points.len() > 1 {
                    self.document.add_object(
                        Shape::Pen {
                            points: std::mem::take(&mut self.pen_points),
                        },
                        color,
                        self.thickness,
                    );
                }
            }
            Tool::Highlighter => {
                if self.pen_points.len() > 1 {
                    self.document.add_object(
                        Shape::Highlighter {
                            points: std::mem::take(&mut self.pen_points),
                        },
                        color.with_alpha(96),
                        self.thickness * 3.0,
                    );
                }
            }
            Tool::Select | Tool::Text | Tool::Number => {}
        }
    }
}

impl eframe::App for ImageEditorApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if ui.input(|input| input.modifiers.ctrl && input.key_pressed(egui::Key::Z)) {
            self.document.undo();
            self.texture = None;
        }
        if ui.input(|input| input.modifiers.ctrl && input.key_pressed(egui::Key::Y)) {
            self.document.redo();
            self.texture = None;
        }
        if ui.input(|input| input.key_pressed(egui::Key::Delete)) {
            self.document.delete_selected();
        }

        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                self.tool_button(ui, Tool::Select, "Pilih dan pindah objek");
                self.tool_button(ui, Tool::Arrow, "Panah");
                self.tool_button(ui, Tool::Line, "Garis");
                self.tool_button(ui, Tool::Rectangle, "Persegi");
                self.tool_button(ui, Tool::Ellipse, "Lingkaran");
                self.tool_button(ui, Tool::Pen, "Pen bebas");
                self.tool_button(ui, Tool::Highlighter, "Highlighter");
                self.tool_button(ui, Tool::Text, "Teks");
                self.tool_button(ui, Tool::Number, "Nomor langkah");
                self.tool_button(ui, Tool::Blur, "Blur data sensitif");
                self.tool_button(ui, Tool::Pixelate, "Pixelate data sensitif");
                self.tool_button(ui, Tool::Crop, "Crop");
                ui.separator();
                ui.color_edit_button_srgb(&mut self.color)
                    .on_hover_text("Warna objek");
                ui.add(egui::Slider::new(&mut self.thickness, 1.0..=24.0).text("Tebal"));
                ui.checkbox(&mut self.filled, "Isi");
                if ui.button("Undo").on_hover_text("Ctrl+Z").clicked() {
                    self.document.undo();
                    self.texture = None;
                }
                if ui.button("Redo").on_hover_text("Ctrl+Y").clicked() {
                    self.document.redo();
                    self.texture = None;
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.button("Putar 90").clicked() {
                    self.document.rotate_cw();
                    self.texture = None;
                }
                if ui.button("Flip H").clicked() {
                    self.document.toggle_flip_horizontal();
                    self.texture = None;
                }
                if ui.button("Flip V").clicked() {
                    self.document.toggle_flip_vertical();
                    self.texture = None;
                }
                if ui.button("Atur Ulang Potong").clicked() {
                    self.document.set_crop(None);
                    self.texture = None;
                }
                let mut scale = self.document.scale();
                if ui
                    .add(egui::Slider::new(&mut scale, 0.1..=2.0).text("Skala output"))
                    .changed()
                {
                    self.document.set_scale(scale);
                }
                if ui.button("Padding 24").clicked() {
                    self.document.set_padding(
                        Padding::uniform(24, EditorColor::WHITE)
                            .with_frame(2, EditorColor::rgb(20, 184, 166)),
                    );
                }
                if ui.button("Tanpa padding").clicked() {
                    self.document.set_padding(Padding::default());
                }
                ui.separator();
                ui.label("Teks:");
                ui.text_edit_singleline(&mut self.text);
                ui.checkbox(&mut self.text_background, "Latar teks");
            });
        });

        egui::Panel::bottom("export").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                egui::ComboBox::from_label("Format")
                    .selected_text(match self.format {
                        ImageFormat::Png => "PNG",
                        ImageFormat::Jpeg => "JPEG",
                        ImageFormat::Webp => "WebP",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.format, ImageFormat::Png, "PNG");
                        ui.selectable_value(&mut self.format, ImageFormat::Jpeg, "JPEG");
                        ui.selectable_value(&mut self.format, ImageFormat::Webp, "WebP");
                    });
                if self.format == ImageFormat::Jpeg {
                    ui.add(egui::Slider::new(&mut self.jpeg_quality, 40..=100).text("Kualitas"));
                }
                if self.format == ImageFormat::Webp {
                    ui.checkbox(&mut self.webp_lossless, "Lossless");
                }
                ui.text_edit_singleline(&mut self.output_path);
                if ui.button("Simpan").clicked() {
                    self.export();
                }
                if ui.button("Salin").clicked() {
                    match self
                        .rendered()
                        .and_then(|image| (self.copy_callback)(&image))
                    {
                        Ok(()) => self.status = "Tersalin ke clipboard".to_string(),
                        Err(error) => self.status = error,
                    }
                }
                let (width, height) = self.document.output_dimensions();
                let estimate = self
                    .rendered()
                    .and_then(|image| {
                        image
                            .encode_to_vec(self.format, self.jpeg_quality, self.webp_lossless)
                            .map_err(|error| error.to_string())
                    })
                    .map(|bytes| bytes.len() / 1024)
                    .unwrap_or(0);
                ui.label(format!("{width} x {height}, sekitar {estimate} KB"));
                ui.label(&self.status);
            });
        });

        egui::CentralPanel::default().show(ui, |ui| {
            if self.texture.is_none()
                && let Ok(rendered) = self.document.render(&self.base) {
                    let image = egui::ColorImage::from_rgba_unmultiplied(
                        [rendered.width as usize, rendered.height as usize],
                        &rendered.rgba,
                    );
                    self.texture = Some(ui.ctx().load_texture(
                        "luke-capture-editor",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                }
            let available = ui.available_size();
            let (doc_w, doc_h) = self.document.document_dimensions();
            let fit = (available.x / doc_w.max(1) as f32)
                .min(available.y / doc_h.max(1) as f32)
                .min(1.0);
            let view_scale = fit * self.zoom;
            let canvas_size = egui::vec2(doc_w as f32 * view_scale, doc_h as f32 * view_scale);
            let (rect, response) = ui.allocate_exact_size(available, egui::Sense::drag());
            let origin = rect.center() - canvas_size / 2.0 + self.pan;
            let image_rect = egui::Rect::from_min_size(origin, canvas_size);
            if let Some(texture) = &self.texture {
                ui.painter().image(
                    texture.id(),
                    image_rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            }
            // Draw vector objects above the base texture for live editing.
            for object in self.document.objects() {
                let bounds = object.bounds();
                let selected = self.document.selection() == Some(object.id);
                if selected {
                    ui.painter().rect_stroke(
                        egui::Rect::from_min_size(
                            origin + egui::vec2(bounds.x * view_scale, bounds.y * view_scale),
                            egui::vec2(bounds.width * view_scale, bounds.height * view_scale),
                        ),
                        0.0,
                        egui::Stroke::new(1.5, egui::Color32::from_rgb(20, 184, 166)),
                        egui::StrokeKind::Outside,
                    );
                }
            }
            if let (Some(start), Some(current)) = (self.drag_start, self.drag_current) {
                let a = origin + egui::vec2(start.x * view_scale, start.y * view_scale);
                let b = origin + egui::vec2(current.x * view_scale, current.y * view_scale);
                ui.painter().rect_stroke(
                    egui::Rect::from_two_pos(a, b),
                    0.0,
                    egui::Stroke::new(2.0, egui::Color32::from_rgb(239, 68, 68)),
                    egui::StrokeKind::Outside,
                );
            }

            let pointer = response.interact_pointer_pos().map(|pos| {
                Point::new(
                    (pos.x - origin.x) / view_scale,
                    (pos.y - origin.y) / view_scale,
                )
            });
            if response.drag_started()
                && let Some(point) = pointer {
                    self.drag_start = Some(point);
                    self.drag_current = Some(point);
                    self.pen_points = vec![point];
                    if self.tool == Tool::Select {
                        self.document.select_at(point);
                    } else if self.tool == Tool::Text {
                        self.document.add_object(
                            Shape::Text {
                                position: point,
                                text: self.text.clone(),
                                font_size: 28.0,
                                background: self
                                    .text_background
                                    .then_some(EditorColor::WHITE),
                            },
                            self.editor_color(),
                            self.thickness,
                        );
                    } else if self.tool == Tool::Number {
                        self.document
                            .add_numbered_step(point, 18.0, self.editor_color());
                    }
                }
            if response.dragged() {
                if let Some(point) = pointer {
                    if self.tool == Tool::Select
                        && let Some(previous) = self.drag_current {
                            self.document
                                .move_selected(point.x - previous.x, point.y - previous.y);
                        }
                    self.drag_current = Some(point);
                    if matches!(self.tool, Tool::Pen | Tool::Highlighter) {
                        self.pen_points.push(point);
                    }
                }
                if ui.input(|input| input.modifiers.shift) {
                    self.pan += response.drag_delta();
                }
            }
            if response.drag_stopped() {
                if let (Some(start), Some(end)) = (self.drag_start, self.drag_current) {
                    self.finish_drag(start, end);
                }
                self.drag_start = None;
                self.drag_current = None;
                self.pen_points.clear();
                self.texture = None;
            }
            if response.hovered() {
                let scroll = ui.input(|input| input.smooth_scroll_delta.y);
                if scroll != 0.0 {
                    self.zoom = (self.zoom * (1.0 + scroll * 0.001)).clamp(0.1, 8.0);
                }
            }
            ui.label("Geser untuk membuat objek. Shift+geser untuk pan. Roda mouse untuk zoom. Delete menghapus objek terpilih.");
        });
    }
}
