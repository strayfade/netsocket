use super::*;
use crate::gfx::{
    self, color, rect, COLOR_ACCENT, COLOR_BG, COLOR_DANGER, COLOR_DIM, COLOR_HOVER, COLOR_INPUT,
    COLOR_MUTED, COLOR_OK, COLOR_OUTLINE, COLOR_OUTLINE_STRONG, COLOR_SELECTED, COLOR_SURFACE,
    COLOR_SURFACE_VARIANT, COLOR_TEXT,
};
use crate::markdown::{parse_markdown, Block, Inline};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

struct DockLayout {
    card: RectF,
    input_h: f32,
    show_suggest: bool,
    row_h: f32,
}

struct Layout {
    dock: DockLayout,
    panels: Vec<(u64, RectF)>,
}

fn intersect(a: RectF, b: RectF) -> Option<RectF> {
    let x1 = a.x.max(b.x);
    let y1 = a.y.max(b.y);
    let x2 = a.right().min(b.right());
    let y2 = a.bottom().min(b.bottom());
    if x2 <= x1 || y2 <= y1 {
        None
    } else {
        Some(RectF::new(x1, y1, x2 - x1, y2 - y1))
    }
}

fn to_d2d(r: RectF) -> D2D_RECT_F {
    rect(r.x, r.y, r.w, r.h)
}

impl App {
    fn compute_layout(&self) -> Layout {
        let s = self.scale;
        let w = self.width;
        let h = self.height;
        let dock_w = (DOCK_MAX_WIDTH * s).min((w - 48.0 * s).max(300.0 * s));
        let query_text = self.query.text();
        let max_text_w = (dock_w - 104.0 * s).max(80.0);
        let text_h = if query_text.is_empty() {
            0.0
        } else {
            self.gfx
                .measure(&query_text, 18.0 * s, 400, false, max_text_w, 0, true)
                .height
        };
        let input_h = (58.0 * s).max(text_h + 28.0 * s).min(h * 0.42);
        let show_suggest = !self.suggestions_suppressed && !self.results.is_empty();
        let row_h = 52.0 * s;
        let rows = self.results.len().min(8) as f32;
        let card_h = input_h
            + if show_suggest {
                rows * row_h + 12.0 * s
            } else {
                0.0
            };
        let dock_x = (w - dock_w) / 2.0;
        let header_reserve = 28.0 * s;
        let dock_y = if self.panels.is_empty() {
            ((h - text_h.max(26.0 * s)) / 2.0 - input_h / 2.0 - 14.0 * s).max(24.0 * s)
        } else {
            (h - header_reserve - card_h).max(24.0 * s)
        };
        let dock = DockLayout {
            card: RectF::new(dock_x, dock_y, dock_w, card_h),
            input_h,
            show_suggest,
            row_h,
        };
        let panels = if self.panels.is_empty() {
            Vec::new()
        } else {
            let margin = 28.0 * s;
            let region = RectF::new(
                margin,
                margin,
                (w - margin * 2.0).max(200.0 * s),
                (dock_y - 14.0 * s - margin).max(160.0 * s),
            );
            self.tile_panels(region)
        };
        Layout { dock, panels }
    }

    fn tile_panels(&self, region: RectF) -> Vec<(u64, RectF)> {
        let s = self.scale;
        let gap = 14.0 * s;
        let min_w = 420.0 * s;
        let min_h = 220.0 * s;
        let max_h = 680.0 * s;
        let target_w = 680.0 * s;
        if self.panels.len() == 1 {
            let panel = &self.panels[0];
            let width = region.w.min((panel.preferred_width * s).max(min_w));
            let height = region.h.min((panel.preferred_height * s).max(min_h));
            let x = region.x + ((region.w - width) / 2.0).max(0.0);
            let y = region.y + ((region.h - height) / 2.0).max(0.0);
            return vec![(panel.id, RectF::new(x, y, width, height))];
        }
        let count = self.panels.len();
        let max_cols_by_width = ((region.w + gap) / (min_w + gap)).floor().max(1.0) as usize;
        let max_cols = count.min(max_cols_by_width);
        let mut best_cols = 1usize;
        let mut best_score = f32::INFINITY;
        for cols in 1..=max_cols {
            let rows = (count + cols - 1) / cols;
            let cell_w = (region.w - gap * (cols as f32 - 1.0)) / cols as f32;
            let cell_h = (region.h - gap * (rows as f32 - 1.0)) / rows as f32;
            if cell_w + 0.5 < min_w {
                continue;
            }
            if rows > 1 && cell_h + 0.5 < min_h {
                continue;
            }
            let empty = (cols * rows - count) as f32;
            let width_penalty = (cell_w - target_w).abs() / target_w;
            let skinny_penalty = if cell_h > cell_w * 1.35 {
                cell_h / cell_w - 1.35
            } else {
                0.0
            };
            let score = width_penalty + skinny_penalty + empty * 0.35;
            if score < best_score {
                best_score = score;
                best_cols = cols;
            }
        }
        let columns = best_cols;
        let rows = (count + columns - 1) / columns;
        let cell_w = (region.w - gap * (columns as f32 - 1.0)) / columns as f32;
        let used_h = region
            .h
            .min(rows as f32 * max_h + gap * (rows as f32 - 1.0));
        let cell_h = (used_h - gap * (rows as f32 - 1.0)) / rows as f32;
        let block_y = region.y + ((region.h - used_h) / 2.0).max(0.0);
        let mut out = Vec::with_capacity(count);
        for (index, panel) in self.panels.iter().enumerate() {
            let row = index / columns;
            let column = index % columns;
            let row_count = columns.min(count - row * columns);
            let row_width = row_count as f32 * cell_w + gap * (row_count as f32 - 1.0);
            let row_x = region.x + (region.w - row_width) / 2.0;
            out.push((
                panel.id,
                RectF::new(
                    row_x + column as f32 * (cell_w + gap),
                    block_y + row as f32 * (cell_h + gap),
                    cell_w,
                    cell_h,
                ),
            ));
        }
        out
    }

    pub(super) fn panel_rects(&self) -> Vec<(u64, RectF)> {
        self.compute_layout().panels
    }

    pub(super) fn render_now(&self) {
        self.hits.borrow_mut().clear();
        let full = RectF::new(0.0, 0.0, self.width, self.height);
        self.push_hit(full, HitAction::Dismiss, CursorKind::Arrow);
        self.gfx.begin();
        self.gfx.fill_rect(to_d2d(full), 0x47000000);
        let layout = self.compute_layout();

        // Draw unfocused panels first, focused panel last.
        let mut ordered: Vec<(u64, RectF)> = layout.panels.clone();
        ordered.sort_by_key(|(id, _)| if Some(*id) == self.focused_panel { 1 } else { 0 });
        for (id, rect) in &ordered {
            if let Some(panel) = self.panels.iter().find(|p| p.id == *id) {
                self.draw_panel(panel, *rect);
            }
        }
        // Dock and suggestions.
        self.draw_dock(&layout.dock);
        if !self.notice.is_empty() {
            self.draw_notice(&layout.dock);
        }
        self.gfx.present();
    }

    fn draw_dock(&self, dock: &DockLayout) {
        let s = self.scale;
        let card = dock.card;
        let hover = |a: &HitAction| self.hover_action.as_ref() == Some(a);
        // Shadow and card body.
        self.gfx
            .fill_rounded(RectF::new(card.x, card.y + 4.0 * s, card.w, card.h).into_rect(), 24.0 * s, 0x55000000);
        let radius = if dock.show_suggest {
            24.0 * s
        } else {
            (dock.input_h * 0.5).min(30.0 * s)
        };
        self.gfx.fill_rounded(to_d2d(card), radius, COLOR_BG);
        let border = if !self.connection.connected && self.connection.lastError.is_empty() {
            COLOR_OUTLINE
        } else if !self.connection.connected {
            0xFF3A2626
        } else {
            COLOR_OUTLINE
        };
        self.gfx.stroke_rounded(to_d2d(card), radius, border, 1.0);
        self.push_hit(card, HitAction::Noop, CursorKind::Arrow);

        // Input target row.
        let input_rect = RectF::new(card.x, card.y, card.w, dock.input_h);
        self.push_hit(input_rect, HitAction::FocusQuery, CursorKind::IBeam);

        // Search glyph.
        let cy = card.y + dock.input_h / 2.0;
        let cx = card.x + 27.0 * s;
        self.gfx.ring(cx, cy - 1.0 * s, 6.0 * s, 1.7 * s, COLOR_MUTED);
        self.gfx.line(
            cx + 4.6 * s,
            cy + 3.6 * s,
            cx + 9.5 * s,
            cy + 8.5 * s,
            COLOR_MUTED,
            1.8 * s,
        );

        let text_x = card.x + 52.0 * s;
        let text_w = (card.w - 52.0 * s - 46.0 * s).max(60.0);
        let pad_y = 13.0 * s;
        let query_text = self.query.text();
        if query_text.is_empty() {
            let line_h = 24.0 * s;
            self.gfx.draw_text(
                "Search, calculate, or ask…",
                text_x,
                card.y + (dock.input_h - line_h) / 2.0,
                text_w,
                17.0 * s,
                400,
                false,
                COLOR_DIM,
                0,
                false,
            );
        } else {
            let max_text_h = dock.input_h - pad_y * 2.0;
            self.gfx.push_clip(rect(text_x, card.y + 8.0 * s, text_w, dock.input_h - 16.0 * s));
            let metrics = self.gfx.draw_text(
                &query_text,
                text_x,
                card.y + pad_y,
                text_w,
                18.0 * s,
                400,
                false,
                COLOR_TEXT,
                0,
                true,
            );
            let _ = max_text_h;
            if self.focus == FieldId::Query && self.visible {
                let (caret_x, caret_y, caret_h) = self.gfx.caret_position(
                    &query_text,
                    18.0 * s,
                    400,
                    false,
                    text_w,
                    true,
                    self.query.caret,
                );
                let y = card.y + pad_y + caret_y;
                self.gfx.line(
                    text_x + caret_x,
                    y,
                    text_x + caret_x,
                    y + caret_h.max(20.0 * s),
                    COLOR_TEXT,
                    1.5 * s,
                );
            }
            self.gfx.pop_clip();
            let _ = metrics;
        }

        // Loading indicator or connection dot at the right of the input.
        let dot_x = card.x + card.w - 24.0 * s;
        if self.loading {
            let spin = (self.now_ms() % 900) as f32 / 900.0 * std::f32::consts::TAU;
            let r = 5.0 * s;
            self.gfx.ring(dot_x, cy, r, 1.6 * s, COLOR_OUTLINE_STRONG);
            let px = dot_x + spin.cos() * r;
            let py = cy + spin.sin() * r;
            self.gfx.ring(px, py, 1.9 * s, 1.6 * s, COLOR_ACCENT);
        } else {
            let dot_color = if self.connection.connected {
                COLOR_OK
            } else if self.connection.authStatus == "pending" {
                0xFFD4A72C
            } else {
                COLOR_DANGER
            };
            self.gfx.fill_rounded(
                rect(dot_x - 3.0 * s, cy - 3.0 * s, 6.0 * s, 6.0 * s),
                3.0 * s,
                dot_color,
            );
        }

        if dock.show_suggest {
            let list_value = self.gfx.line(
                card.x + 16.0 * s,
                card.y + dock.input_h,
                card.right() - 16.0 * s,
                card.y + dock.input_h,
                0xFF1E1E1E,
                1.0,
            );
            let _ = list_value;
            let row_h = dock.row_h;
            let start_y = card.y + dock.input_h + 6.0 * s;
            let max_rows = 8usize;
            for (index, result) in self.results.iter().take(max_rows).enumerate() {
                let row = RectF::new(
                    card.x + 8.0 * s,
                    start_y + index as f32 * row_h,
                    card.w - 16.0 * s,
                    row_h,
                );
                let active = index == self.selected || hover(&HitAction::Suggestion(index));
                if active {
                    self.gfx.fill_rounded(to_d2d(row), 12.0 * s, COLOR_SELECTED);
                }
                self.push_hit(row, HitAction::Suggestion(index), CursorKind::Hand);
                let cat_w = 86.0 * s;
                self.gfx.draw_text(
                    &result.category.to_uppercase().as_str(),
                    row.right() - cat_w - 12.0 * s,
                    row.y + 10.0 * s,
                    cat_w,
                    10.5 * s,
                    500,
                    false,
                    if active { COLOR_MUTED } else { COLOR_DIM },
                    2,
                    false,
                );
                let title_w = row.w - cat_w - 36.0 * s;
                self.gfx.draw_text_clipped(
                    &result.title,
                    row.x + 12.0 * s,
                    row.y + 7.0 * s,
                    title_w,
                    20.0 * s,
                    14.5 * s,
                    500,
                    false,
                    COLOR_TEXT,
                );
                self.gfx.draw_text_clipped(
                    &result.subtitle,
                    row.x + 12.0 * s,
                    row.y + 27.0 * s,
                    title_w,
                    18.0 * s,
                    12.5 * s,
                    400,
                    false,
                    COLOR_MUTED,
                );
            }
        }
    }

    fn draw_notice(&self, dock: &DockLayout) {
        let s = self.scale;
        let color_hex = if self.notice_error { COLOR_DANGER } else { COLOR_MUTED };
        let metrics = self
            .gfx
            .measure(&self.notice, 12.5 * s, 400, false, 520.0 * s, 0, true);
        let w = metrics.width.min(520.0 * s) + 24.0 * s;
        let h = metrics.height + 12.0 * s;
        let y = if self.panels.is_empty() {
            dock.card.bottom() + 10.0 * s
        } else {
            (dock.card.y - h - 8.0 * s).max(8.0 * s)
        };
        let pill = RectF::new((self.width - w) / 2.0, y, w, h);
        self.gfx.fill_rounded(to_d2d(pill), 8.0 * s, 0xEE080808);
        self.gfx.stroke_rounded(to_d2d(pill), 8.0 * s, COLOR_OUTLINE, 1.0);
        self.gfx
            .draw_text(&self.notice, pill.x + 12.0 * s, pill.y + 6.0 * s, (pill.w - 24.0 * s).max(40.0), 12.5 * s, 400, false, color_hex, 0, true);
    }

    fn draw_panel(&self, panel: &Panel, r: RectF) {
        let s = self.scale;
        let focused = self.focused_panel == Some(panel.id);
        // Shadow and shell.
        self.gfx.fill_rounded(
            to_d2d(RectF::new(r.x, r.y + 8.0 * s, r.w, r.h)),
            24.0 * s,
            0x66000000,
        );
        self.gfx.fill_rounded(to_d2d(r), 24.0 * s, COLOR_BG);
        self.gfx.stroke_rounded(
            to_d2d(r),
            24.0 * s,
            if focused { COLOR_OUTLINE_STRONG } else { COLOR_OUTLINE },
            1.0,
        );
        self.push_hit(r, HitAction::FocusPanel(panel.id), CursorKind::Arrow);

        // Header.
        self.gfx.draw_text_clipped(
            &panel.title,
            r.x + 16.0 * s,
            r.y + 13.0 * s,
            r.w - 70.0 * s,
            24.0 * s,
            18.0 * s,
            600,
            false,
            COLOR_TEXT,
        );
        let close = RectF::new(r.right() - 44.0 * s, r.y + 8.0 * s, 36.0 * s, 36.0 * s);
        let close_hover = self.hover_action.as_ref() == Some(&HitAction::ClosePanel(panel.id));
        if close_hover {
            self.gfx.fill_rounded(to_d2d(close), 8.0 * s, COLOR_HOVER);
        }
        self.push_hit(close, HitAction::ClosePanel(panel.id), CursorKind::Hand);
        let cx = close.x + close.w / 2.0;
        let cy = close.y + close.h / 2.0;
        let k = 5.2 * s;
        self.gfx.line(cx - k, cy - k, cx + k, cy + k, COLOR_TEXT, 1.6 * s);
        self.gfx.line(cx + k, cy - k, cx - k, cy + k, COLOR_TEXT, 1.6 * s);

        let body = RectF::new(
            r.x + 16.0 * s,
            r.y + 54.0 * s,
            (r.w - 32.0 * s).max(10.0),
            (r.h - 54.0 * s - 14.0 * s).max(10.0),
        );
        self.gfx.push_clip(to_d2d(body));
        let max_scroll = match &panel.kind {
            PanelKind::Response { text, scroll, max_scroll, .. } => {
                let y = self.draw_response_body(text, body, scroll.get());
                max_scroll.set((y - body.y + scroll.get()).max(0.0));
                max_scroll.get()
            }
            PanelKind::Settings { scroll, max_scroll } => {
                let y = self.draw_settings_body(panel.id, body, scroll.get());
                max_scroll.set((y - body.y + scroll.get()).max(0.0));
                max_scroll.get()
            }
            PanelKind::Otp {
                accounts,
                loading,
                message,
                scroll,
                max_scroll,
            } => {
                let y = self.draw_otp_body(accounts, *loading, message, body, scroll.get());
                max_scroll.set((y - body.y + scroll.get()).max(0.0));
                max_scroll.get()
            }
        };
        self.gfx.pop_clip();
        // Clamp scroll if content shrank.
        if panel.scroll() > max_scroll {
            panel.set_scroll(max_scroll);
        }
        if max_scroll > 0.0 {
            let track = RectF::new(r.right() - 9.0 * s, body.y, 4.0 * s, body.h);
            self.gfx.fill_rounded(to_d2d(track), 2.0 * s, 0xFF1A1A1A);
            let view_ratio = (body.h / (body.h + max_scroll)).clamp(0.08, 1.0);
            let thumb_h = (body.h * view_ratio).max(24.0 * s);
            let offset = (panel.scroll() / max_scroll) * (body.h - thumb_h);
            let thumb = RectF::new(track.x, body.y + offset, track.w, thumb_h);
            self.gfx.fill_rounded(to_d2d(thumb), 2.0 * s, 0xFF4A4A4A);
        }
    }

    fn draw_response_body(&self, text: &str, body: RectF, scroll: f32) -> f32 {
        let s = self.scale;
        let blocks = parse_markdown(text);
        let content_w = (body.w - 8.0 * s).max(40.0);
        let x = body.x;
        let mut y = body.y + 4.0 * s - scroll;
        for block in blocks {
            match block {
                Block::Heading { level, inlines } => {
                    let size = match level {
                        1 => 23.0,
                        2 => 20.0,
                        3 => 17.5,
                        _ => 16.0,
                    } * s;
                    y += 6.0 * s;
                    y = self.draw_inline_flow(
                        &inlines, x, y, content_w, size, 600, COLOR_TEXT, body, 1.35,
                    );
                    y += 6.0 * s;
                }
                Block::Paragraph(inlines) => {
                    y = self.draw_inline_flow(
                        &inlines,
                        x,
                        y,
                        content_w,
                        15.0 * s,
                        400,
                        COLOR_TEXT,
                        body,
                        1.55,
                    );
                    y += 11.0 * s;
                }
                Block::CodeBlock { text: code, .. } => {
                    let code_size = 12.8 * s;
                    let line_h = code_size * 1.55;
                    let lines = code.lines().count().max(1) as f32;
                    let h = lines * line_h + 20.0 * s;
                    let box_rect = rect(x, y, content_w, h);
                    self.gfx.fill_rounded(box_rect, 8.0 * s, COLOR_SURFACE_VARIANT);
                    self.gfx.stroke_rounded(box_rect, 8.0 * s, COLOR_OUTLINE, 1.0);
                    self.gfx.push_clip(rect(x + 10.0 * s, y + 8.0 * s, content_w - 20.0 * s, h - 16.0 * s));
                    let (layout, _) =
                        self.gfx
                            .layout(&code, code_size, 400, true, 100000.0, 0, false);
                    self.gfx.draw_layout(&layout, x + 12.0 * s, y + 10.0 * s, 0xFFE6E6E6);
                    self.gfx.pop_clip();
                    y += h + 12.0 * s;
                }
                Block::ListItem { marker, indent, inlines } => {
                    let indent_px = indent as f32 * 16.0 * s;
                    let marker_x = x + 2.0 * s + indent_px;
                    self.gfx.draw_text(
                        &marker,
                        marker_x,
                        y,
                        24.0 * s,
                        14.0 * s,
                        400,
                        false,
                        COLOR_MUTED,
                        0,
                        false,
                    );
                    let flow_x = x + 22.0 * s + indent_px;
                    y = self.draw_inline_flow(
                        &inlines,
                        flow_x,
                        y,
                        (content_w - 22.0 * s - indent_px).max(40.0),
                        14.5 * s,
                        400,
                        COLOR_TEXT,
                        body,
                        1.55,
                    );
                    y += 5.0 * s;
                }
                Block::Quote(inlines) => {
                    let start_y = y;
                    let flow_x = x + 14.0 * s;
                    y = self.draw_inline_flow(
                        &inlines,
                        flow_x,
                        y,
                        (content_w - 14.0 * s).max(40.0),
                        14.5 * s,
                        400,
                        COLOR_MUTED,
                        body,
                        1.55,
                    );
                    self.gfx
                        .line(x + 2.0 * s, start_y + 2.0 * s, x + 2.0 * s, (y - 4.0 * s).max(start_y + 4.0 * s), COLOR_OUTLINE_STRONG, 2.0 * s);
                    y += 10.0 * s;
                }
                Block::Rule => {
                    y += 6.0 * s;
                    self.gfx.line(x, y, x + content_w, y, COLOR_OUTLINE, 1.0);
                    y += 12.0 * s;
                }
            }
        }
        y + 6.0 * s
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_inline_flow(
        &self,
        inlines: &[Inline],
        x: f32,
        mut y: f32,
        width: f32,
        size: f32,
        weight: u16,
        base_color: u32,
        body: RectF,
        line_ratio: f32,
    ) -> f32 {
        #[derive(Clone)]
        struct Tok {
            text: String,
            kind: u8, // 0 text, 1 bold, 2 italic, 3 code, 4 link
            url: Option<String>,
        }
        let mut tokens: Vec<Tok> = Vec::new();
        for inline in inlines {
            let (text, kind, url) = match inline {
                Inline::Text(t) => (t.as_str(), 0u8, None),
                Inline::Bold(t) => (t.as_str(), 1u8, None),
                Inline::Italic(t) => (t.as_str(), 2u8, None),
                Inline::Code(t) => (t.as_str(), 3u8, None),
                Inline::Link { text, url } => (text.as_str(), 4u8, Some(url.clone())),
            };
            // Split into words while keeping whitespace/newlines.
            let mut buf = String::new();
            let flush = |buf: &mut String, out: &mut Vec<Tok>| {
                if !buf.is_empty() {
                    out.push(Tok {
                        text: std::mem::take(buf),
                        kind,
                        url: url.clone(),
                    });
                }
            };
            for ch in text.chars() {
                if ch == '\n' {
                    flush(&mut buf, &mut tokens);
                    tokens.push(Tok {
                        text: "\n".to_string(),
                        kind,
                        url: None,
                    });
                } else if ch.is_whitespace() {
                    if buf.chars().last().map(|c| c.is_whitespace()).unwrap_or(false) {
                        buf.push(' ');
                    } else {
                        flush(&mut buf, &mut tokens);
                        buf.push(' ');
                    }
                } else {
                    if buf.chars().last().map(|c| c.is_whitespace()).unwrap_or(false) {
                        flush(&mut buf, &mut tokens);
                    }
                    buf.push(ch);
                }
            }
            flush(&mut buf, &mut tokens);
        }

        let line_h = size * line_ratio;
        let mut line_x = x;
        let mut line_y = y;
        let mut line_started = false;
        let tok_weight = |kind: u8| -> u16 {
            match kind {
                1 => 600,
                3 => 400,
                _ => weight,
            }
        };
        let tok_color = |kind: u8| -> u32 {
            match kind {
                4 => COLOR_ACCENT,
                3 => 0xFFEDEDED,
                _ => base_color,
            }
        };
        for tok in &tokens {
            if tok.text == "\n" {
                line_y += line_h;
                line_x = x;
                line_started = false;
                continue;
            }
            let mono = tok.kind == 3;
            let italic = tok.kind == 2;
            let tsize = if mono { size * 0.92 } else { size };
            let is_space = tok.text.chars().all(|c| c == ' ');
            let tw = if is_space {
                self.gfx.space_width(tsize, tok_weight(tok.kind), mono)
            } else if italic {
                self.gfx
                    .measure_italic(&tok.text, tsize, tok_weight(tok.kind), mono, 100000.0, 0, false)
                    .width
            } else {
                self.gfx
                    .measure(&tok.text, tsize, tok_weight(tok.kind), mono, 100000.0, 0, false)
                    .width
            };
            if line_x + tw > x + width && line_started && !is_space {
                line_y += line_h;
                line_x = x;
                line_started = false;
            }
            if is_space && !line_started {
                continue;
            }
            if is_space {
                line_x += tw;
                line_started = true;
                continue;
            }
            let ty = line_y + (line_h - tsize * 1.25) / 2.0;
            if tok.kind == 3 {
                self.gfx.fill_rounded(
                    rect(line_x - 2.0 * self.scale, ty + 1.0 * self.scale, tw + 4.0 * self.scale, tsize * 1.3),
                    5.0 * self.scale,
                    COLOR_SURFACE_VARIANT,
                );
            }
            if italic {
                self.gfx.draw_text_italic(
                    &tok.text,
                    line_x,
                    ty,
                    tw + 4.0,
                    tsize,
                    tok_weight(tok.kind),
                    mono,
                    tok_color(tok.kind),
                );
            } else {
                self.gfx.draw_text(
                    &tok.text,
                    line_x,
                    ty,
                    tw + 4.0,
                    tsize,
                    tok_weight(tok.kind),
                    mono,
                    tok_color(tok.kind),
                    0,
                    false,
                );
            }
            if tok.kind == 4 {
                self.gfx.line(
                    line_x,
                    ty + tsize * 1.2,
                    line_x + tw,
                    ty + tsize * 1.2,
                    COLOR_ACCENT,
                    1.0 * self.scale,
                );
                if let Some(url) = &tok.url {
                    if let Some(visible) = intersect(
                        RectF::new(line_x, line_y, tw, line_h),
                        RectF::new(body.x, body.y, body.w, body.h),
                    ) {
                        self.push_hit(visible, HitAction::Link(url.clone()), CursorKind::Hand);
                    }
                }
            }
            line_x += tw;
            line_started = true;
        }
        y = if line_started { line_y + line_h } else { line_y };
        y
    }

    fn draw_settings_body(&self, panel_id: u64, body: RectF, scroll: f32) -> f32 {
        let s = self.scale;
        let x = body.x;
        let content_w = (body.w - 10.0 * s).max(100.0);
        let right = x + content_w;
        let mut y = body.y + 2.0 * s - scroll;
        let divider = |gfx: &Gfx, y: &mut f32| {
            gfx.line(x, *y, right, *y, 0xFF1B1B1B, 1.0);
            *y += 12.0 * s;
        };
        let section = |gfx: &Gfx, y: &mut f32, label: &str| {
            gfx.draw_text(
                &label.to_uppercase(),
                x,
                *y,
                content_w,
                10.5 * s,
                600,
                false,
                COLOR_DIM,
                0,
                false,
            );
            *y += 20.0 * s;
        };

        section(&self.gfx, &mut y, "Connection");
        let label_size = 13.5 * s;
        let input_w = (content_w * 0.55).min(360.0 * s).max(180.0 * s);
        self.gfx.draw_text(
            "Websocket URL",
            x,
            y + 9.0 * s,
            content_w - input_w - 16.0 * s,
            label_size,
            500,
            false,
            COLOR_TEXT,
            0,
            false,
        );
        let url_rect = RectF::new(right - input_w, y, input_w, 38.0 * s);
        let url_value = match self.settings.profiles.get(&self.settings.activeProfile) {
            Some(profile) => profile.url.clone(),
            None => String::new(),
        };
        self.draw_input_field(
            url_rect,
            FieldId::WsUrl,
            &url_value,
            "ws://127.0.0.1:4675",
            self.field_edit.as_ref().filter(|(f, _)| *f == FieldId::WsUrl).map(|(_, e)| e),
        );
        y += 44.0 * s;
        if self.connection.authStatus == "pending" {
            self.gfx.draw_text(
                "Waiting for approval in the dashboard under Settings → Devices.",
                x,
                y,
                content_w,
                12.0 * s,
                400,
                false,
                COLOR_MUTED,
                0,
                true,
            );
            y += 20.0 * s;
        } else if self.connection.authStatus == "denied" {
            self.gfx.draw_text(
                "This device was denied. Ask an admin to re-approve it.",
                x,
                y,
                content_w,
                12.0 * s,
                400,
                false,
                COLOR_DANGER,
                0,
                true,
            );
            y += 20.0 * s;
        } else if !self.connection.lastError.is_empty() && !self.connection.connected {
            self.gfx.draw_text(
                &self.connection.lastError,
                x,
                y,
                content_w,
                12.0 * s,
                400,
                false,
                COLOR_DANGER,
                0,
                true,
            );
            y += 20.0 * s;
        }
        y += 4.0 * s;
        divider(&self.gfx, &mut y);

        section(&self.gfx, &mut y, "Hotkeys");
        let hotkey_rows = [
            ("Global hotkey", HotkeyField::Show, self.settings.hotkey.clone()),
            (
                "Copy last response",
                HotkeyField::CopyLast,
                self.settings.copyLastResponseHotkey.clone(),
            ),
            (
                "Type last response",
                HotkeyField::TypeLast,
                self.settings.typeLastResponseHotkey.clone(),
            ),
        ];
        for (label, field, value) in hotkey_rows {
            self.gfx.draw_text(
                label,
                x,
                y + 8.0 * s,
                content_w - input_w - 16.0 * s,
                label_size,
                500,
                false,
                COLOR_TEXT,
                0,
                false,
            );
            let btn = RectF::new(right - input_w.min(260.0 * s), y, input_w.min(260.0 * s), 34.0 * s);
            let capturing = self.hotkey_capture == Some(field);
            let hovered = self.hover_action.as_ref() == Some(&HitAction::Hotkey(field));
            self.gfx
                .fill_rounded(to_d2d(btn), 8.0 * s, if hovered { 0xFF1A1A1A } else { COLOR_SURFACE_VARIANT });
            self.gfx
                .stroke_rounded(to_d2d(btn), 8.0 * s, if capturing { COLOR_TEXT } else { COLOR_OUTLINE }, 1.0);
            let text = if capturing {
                "Press keys…".to_string()
            } else if value.is_empty() {
                "Not set".to_string()
            } else {
                value
            };
            self.gfx.draw_text(
                &text,
                btn.x + 10.0 * s,
                btn.y + 8.0 * s,
                btn.w - 20.0 * s,
                13.0 * s,
                400,
                false,
                if capturing { COLOR_TEXT } else { COLOR_MUTED },
                1,
                false,
            );
            self.push_hit(btn, HitAction::Hotkey(field), CursorKind::Hand);
            y += 42.0 * s;
        }
        y += 2.0 * s;
        divider(&self.gfx, &mut y);

        section(&self.gfx, &mut y, "Behaviour");
        let toggle_rows = [
            ("Open on startup", ToggleField::OpenAtLogin, self.settings.openAtLogin, false),
            (
                "Automatic updates",
                ToggleField::AutoUpdate,
                self.settings.autoUpdateEnabled,
                true,
            ),
            ("Send clipboard", ToggleField::SendClipboard, self.settings.sendClipboard, false),
            (
                "Receive clipboard",
                ToggleField::ReceiveClipboard,
                self.settings.receiveClipboard,
                false,
            ),
            (
                "Animations",
                ToggleField::Animations,
                self.settings.animationsEnabled,
                false,
            ),
        ];
        for (label, field, on, show_check) in toggle_rows {
            self.gfx.draw_text(
                label,
                x,
                y + 11.0 * s,
                content_w - 130.0 * s,
                label_size,
                500,
                false,
                COLOR_TEXT,
                0,
                false,
            );
            let sw = 46.0 * s;
            let sh = 26.0 * s;
            let sw_rect = RectF::new(right - sw, y + 9.0 * s, sw, sh);
            if show_check {
                let check = RectF::new(sw_rect.x - 98.0 * s, y + 7.0 * s, 88.0 * s, 30.0 * s);
                let hovered = self.hover_action.as_ref() == Some(&HitAction::CheckUpdates);
                self.gfx.draw_text(
                    "Check now",
                    check.x,
                    check.y + 7.0 * s,
                    check.w,
                    12.0 * s,
                    500,
                    false,
                    if hovered { COLOR_TEXT } else { COLOR_ACCENT },
                    2,
                    false,
                );
                self.push_hit(check, HitAction::CheckUpdates, CursorKind::Hand);
            }
            let hovered = self.hover_action.as_ref() == Some(&HitAction::Toggle(field));
            self.gfx.fill_rounded(
                to_d2d(sw_rect),
                sh / 2.0,
                if on { COLOR_TEXT } else if hovered { 0xFF1D1D1D } else { COLOR_SURFACE_VARIANT },
            );
            if !on {
                self.gfx.stroke_rounded(to_d2d(sw_rect), sh / 2.0, COLOR_OUTLINE, 1.0);
            }
            let thumb_d = 20.0 * s;
            let tx = if on {
                sw_rect.right() - 3.0 * s - thumb_d
            } else {
                sw_rect.x + 3.0 * s
            };
            let thumb = RectF::new(tx, sw_rect.y + 3.0 * s, thumb_d, thumb_d);
            self.gfx.fill_rounded(
                to_d2d(thumb),
                thumb_d / 2.0,
                if on { COLOR_BG } else { COLOR_MUTED },
            );
            self.push_hit(sw_rect, HitAction::Toggle(field), CursorKind::Hand);
            y += 46.0 * s;
        }
        y += 2.0 * s;
        divider(&self.gfx, &mut y);

        section(&self.gfx, &mut y, "Device");
        self.gfx.draw_text(
            "Device name",
            x,
            y + 9.0 * s,
            content_w - input_w - 16.0 * s,
            label_size,
            500,
            false,
            COLOR_TEXT,
            0,
            false,
        );
        let name_rect = RectF::new(right - input_w, y, input_w, 38.0 * s);
        self.draw_input_field(
            name_rect,
            FieldId::DeviceName,
            &self.settings.deviceName,
            "Desktop overlay",
            self.field_edit
                .as_ref()
                .filter(|(f, _)| *f == FieldId::DeviceName)
                .map(|(_, e)| e),
        );
        y += 46.0 * s;
        self.gfx.draw_text(
            "Device ID",
            x,
            y,
            content_w,
            label_size,
            500,
            false,
            COLOR_TEXT,
            0,
            false,
        );
        y += 22.0 * s;
        let id_rect = RectF::new(x, y, content_w, 34.0 * s);
        self.gfx.fill_rounded(to_d2d(id_rect), 8.0 * s, COLOR_SURFACE_VARIANT);
        self.gfx.push_clip(rect(id_rect.x + 10.0 * s, id_rect.y, id_rect.w - 20.0 * s, id_rect.h));
        self.gfx.draw_text_clipped(
            if self.settings.deviceId.is_empty() { "Not assigned yet" } else { &self.settings.deviceId },
            id_rect.x + 10.0 * s,
            id_rect.y + 10.0 * s,
            id_rect.w - 20.0 * s,
            16.0 * s,
            12.0 * s,
            400,
            true,
            COLOR_MUTED,
        );
        self.gfx.pop_clip();
        if !self.settings.deviceId.is_empty() {
            self.push_hit(id_rect, HitAction::CopyText(self.settings.deviceId.clone()), CursorKind::Hand);
        } else {
            self.push_hit(id_rect, HitAction::Noop, CursorKind::Arrow);
        }
        y += 48.0 * s;
        divider(&self.gfx, &mut y);

        section(&self.gfx, &mut y, "Preferences");
        self.gfx.draw_text(
            "Web search",
            x,
            y + 10.0 * s,
            content_w - input_w - 16.0 * s,
            label_size,
            500,
            false,
            COLOR_TEXT,
            0,
            false,
        );
        let engine_display = match self.settings.searchEngine.as_str() {
            "bing" => "Bing",
            "duckduckgo" => "DuckDuckGo",
            _ => "Google",
        };
        let select_rect = RectF::new(right - 170.0 * s, y, 170.0 * s, 36.0 * s);
        let select_hover = self.hover_action.as_ref() == Some(&HitAction::CycleSearchEngine);
        self.gfx.fill_rounded(
            to_d2d(select_rect),
            8.0 * s,
            if select_hover { 0xFF1A1A1A } else { COLOR_SURFACE_VARIANT },
        );
        self.gfx.stroke_rounded(to_d2d(select_rect), 8.0 * s, COLOR_OUTLINE, 1.0);
        self.gfx.draw_text(
            engine_display,
            select_rect.x + 12.0 * s,
            select_rect.y + 9.0 * s,
            select_rect.w - 40.0 * s,
            13.0 * s,
            400,
            false,
            COLOR_TEXT,
            0,
            false,
        );
        let ax = select_rect.right() - 19.0 * s;
        let ay = select_rect.y + 15.0 * s;
        self.gfx.line(ax - 4.0 * s, ay, ax, ay + 4.0 * s, COLOR_MUTED, 1.4 * s);
        self.gfx.line(ax, ay + 4.0 * s, ax + 4.0 * s, ay, COLOR_MUTED, 1.4 * s);
        self.push_hit(select_rect, HitAction::CycleSearchEngine, CursorKind::Hand);
        y += 48.0 * s;

        self.gfx.draw_text(
            "Response timeout",
            x,
            y,
            content_w - 60.0 * s,
            label_size,
            500,
            false,
            COLOR_TEXT,
            0,
            false,
        );
        self.gfx.draw_text(
            &format!("{}s", self.settings.responseTimeoutSeconds),
            right - 60.0 * s,
            y,
            60.0 * s,
            label_size,
            500,
            false,
            COLOR_MUTED,
            2,
            false,
        );
        y += 28.0 * s;
        let track = RectF::new(x, y + 6.0 * s, content_w, 4.0 * s);
        let frac = ((self.settings.responseTimeoutSeconds.saturating_sub(MIN_TIMEOUT)) as f32
            / (MAX_TIMEOUT - MIN_TIMEOUT) as f32)
            .clamp(0.0, 1.0);
        self.gfx.fill_rounded(to_d2d(track), 2.0 * s, 0xFF2B2B2B);
        self.gfx
            .fill_rounded(rect(track.x, track.y, track.w * frac, track.h), 2.0 * s, COLOR_TEXT);
        let thumb_x = track.x + track.w * frac;
        let thumb_y = track.y + track.h / 2.0;
        self.gfx
            .fill_rounded(rect(thumb_x - 7.0 * s, thumb_y - 7.0 * s, 14.0 * s, 14.0 * s), 7.0 * s, COLOR_TEXT);
        let slider_hit = RectF::new(track.x - 8.0 * s, y - 6.0 * s, track.w + 16.0 * s, 28.0 * s);
        self.slider_rect.set(slider_hit);
        self.push_hit(slider_hit, HitAction::FocusPanel(panel_id), CursorKind::Hand);
        y += 34.0 * s;
        if let Some(message) = self.update_status.message.clone() {
            if matches!(
                self.update_status.state.as_str(),
                "up-to-date" | "error" | "checking" | "downloading"
            ) {
                self.gfx.draw_text(
                    &message,
                    x,
                    y,
                    content_w,
                    12.0 * s,
                    400,
                    false,
                    if self.update_status.state == "error" { COLOR_DANGER } else { COLOR_MUTED },
                    0,
                    true,
                );
                y += 20.0 * s;
            }
        }
        y + 8.0 * s
    }

    fn draw_input_field(
        &self,
        r: RectF,
        field: FieldId,
        value: &str,
        placeholder: &str,
        edit: Option<&TextEdit>,
    ) {
        let s = self.scale;
        let active = self.focus == field && edit.is_some();
        let hovered = self.hover_action.as_ref() == Some(&HitAction::FocusField(field));
        self.gfx.fill_rounded(
            to_d2d(r),
            8.0 * s,
            if hovered && !active { 0xFF151515 } else { COLOR_INPUT },
        );
        self.gfx
            .stroke_rounded(to_d2d(r), 8.0 * s, if active { COLOR_TEXT } else { COLOR_OUTLINE }, 1.0);
        self.push_hit(r, HitAction::FocusField(field), CursorKind::IBeam);
        let inner = RectF::new(r.x + 12.0 * s, r.y + 4.0 * s, (r.w - 24.0 * s).max(10.0), r.h - 8.0 * s);
        self.gfx.push_clip(to_d2d(inner));
        if let Some(edit) = edit {
            let text = edit.text();
            let text_w = self
                .gfx
                .measure(&text, 13.0 * s, 400, false, 100000.0, 0, false)
                .width;
            let caret_w = self
                .gfx
                .measure(
                    &edit.chars[..edit.caret.min(edit.chars.len())].iter().collect::<String>(),
                    13.0 * s,
                    400,
                    false,
                    100000.0,
                    0,
                    false,
                )
                .width;
            let scroll_x = (caret_w - (inner.w - 2.0)).max(0.0);
            let ty = r.y + (r.h - 20.0 * s) / 2.0;
            if text.is_empty() {
                self.gfx.draw_text(placeholder, inner.x, ty, inner.w, 13.0 * s, 400, false, COLOR_DIM, 0, false);
            } else {
                self.gfx.draw_text(&text, inner.x - scroll_x, ty, text_w + 4.0, 13.0 * s, 400, false, COLOR_TEXT, 0, false);
            }
            if active {
                self.gfx.line(
                    inner.x + caret_w - scroll_x,
                    ty + 1.0 * s,
                    inner.x + caret_w - scroll_x,
                    ty + 19.0 * s,
                    COLOR_TEXT,
                    1.4 * s,
                );
            }
        } else if value.is_empty() {
            self.gfx.draw_text(placeholder, inner.x, r.y + (r.h - 20.0 * s) / 2.0, inner.w, 13.0 * s, 400, false, COLOR_DIM, 0, false);
        } else {
            self.gfx.draw_text_clipped(
                value,
                inner.x,
                r.y + (r.h - 20.0 * s) / 2.0,
                inner.w,
                20.0 * s,
                13.0 * s,
                400,
                false,
                COLOR_TEXT,
            );
        }
        self.gfx.pop_clip();
    }

    fn draw_otp_body(
        &self,
        accounts: &[OtpAccount],
        loading: bool,
        message: &str,
        body: RectF,
        scroll: f32,
    ) -> f32 {
        let s = self.scale;
        let content_w = (body.w - 8.0 * s).max(80.0);
        let x = body.x;
        let mut y = body.y + 2.0 * s - scroll;
        if accounts.is_empty() {
            let text = if loading {
                "Loading…"
            } else if !message.is_empty() {
                message
            } else {
                "No OTP accounts."
            };
            let metrics = self
                .gfx
                .measure(text, 13.5 * s, 400, false, content_w, 1, true);
            let top = body.y + (body.h - metrics.height) / 2.0 - 8.0 * s;
            if loading {
                self.gfx.ring(body.x + body.w / 2.0, top - 22.0 * s, 9.0 * s, 2.0 * s, COLOR_OUTLINE_STRONG);
                let spin = (self.now_ms() % 900) as f32 / 900.0 * std::f32::consts::TAU;
                let px = body.x + body.w / 2.0 + spin.cos() * 9.0 * s;
                let py = top - 22.0 * s + spin.sin() * 9.0 * s;
                self.gfx.fill_rounded(rect(px - 2.2 * s, py - 2.2 * s, 4.4 * s, 4.4 * s), 2.2 * s, COLOR_ACCENT);
            }
            self.gfx.draw_text(
                text,
                x,
                top,
                content_w,
                13.5 * s,
                400,
                false,
                COLOR_MUTED,
                1,
                true,
            );
            return top + metrics.height + 20.0 * s;
        }
        let row_h = 76.0 * s;
        let now = self.now_ms();
        let millis = otp::millis_remaining(now) as f32;
        let frac = (millis / (otp::TOTP_PERIOD_SECONDS as f32 * 1000.0)).clamp(0.0, 1.0);
        for (index, account) in accounts.iter().enumerate() {
            let row = RectF::new(x, y, content_w, row_h);
            let hovered = self.hover_action.as_ref() == Some(&HitAction::CopyOtp(index));
            self.gfx
                .fill_rounded(to_d2d(row), 14.0 * s, if hovered { 0xFF171717 } else { 0xFF0D0D0D });
            self.gfx.stroke_rounded(to_d2d(row), 14.0 * s, 0xFF1D1D1D, 1.0);
            self.push_hit(row, HitAction::CopyOtp(index), CursorKind::Hand);
            let issuer = if account.issuer.trim().is_empty() {
                account.key.as_str()
            } else {
                account.issuer.as_str()
            };
            self.gfx.draw_text_clipped(
                issuer,
                row.x + 14.0 * s,
                row.y + 12.0 * s,
                row.w * 0.54,
                20.0 * s,
                14.5 * s,
                500,
                false,
                COLOR_TEXT,
            );
            if !account.account.is_empty() {
                self.gfx.draw_text_clipped(
                    &account.account,
                    row.x + row.w * 0.56,
                    row.y + 13.0 * s,
                    row.w * 0.40 - 14.0 * s,
                    20.0 * s,
                    12.5 * s,
                    400,
                    false,
                    COLOR_MUTED,
                );
            }
            let code = otp::format_otp_code(account.code.as_deref().unwrap_or(""));
            self.gfx.draw_text(
                &code,
                row.x + 14.0 * s,
                row.y + 34.0 * s,
                row.w - 28.0 * s,
                21.0 * s,
                400,
                true,
                COLOR_TEXT,
                0,
                false,
            );
            let bar = RectF::new(row.x + 14.0 * s, row.bottom() - 11.0 * s, row.w - 28.0 * s, 2.0 * s);
            self.gfx.fill_rounded(to_d2d(bar), 1.0 * s, 0xFF242424);
            self.gfx
                .fill_rounded(rect(bar.x, bar.y, bar.w * frac, bar.h), 1.0 * s, COLOR_TEXT);
            y += row_h + 10.0 * s;
        }
        y + 4.0 * s
    }
}

trait IntoRect {
    fn into_rect(self) -> D2D_RECT_F;
}

impl IntoRect for RectF {
    fn into_rect(self) -> D2D_RECT_F {
        to_d2d(self)
    }
}

// Keep helper imports referenced even when compiler strips unused paths.
#[allow(dead_code)]
fn _gfx_helpers() {
    let _ = gfx::inset(rect(0.0, 0.0, 1.0, 1.0), 0.0, 0.0);
    let _ = color(0xFFFFFFFF);
}
