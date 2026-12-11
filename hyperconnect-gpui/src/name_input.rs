use std::ops::Range;

use gpui::{
    Bounds, ContentMask, Context, ElementInputHandler, EntityInputHandler, FocusHandle,
    MouseButton, Pixels, Point, SharedString, TextAlign, TextRun, UTF16Selection, Window, canvas,
    div, fill, point, prelude::*, px, rgb, size,
};

pub struct NameInput {
    text: String,
    selection: Range<usize>,
    marked: Option<Range<usize>>,
    focus: FocusHandle,
}

impl NameInput {
    pub fn new(text: String, cx: &mut Context<Self>) -> Self {
        let selection = 0..text.len();
        Self {
            text,
            selection,
            marked: None,
            focus: cx.focus_handle(),
        }
    }

    pub fn value(&self) -> Option<&str> {
        self.marked.is_none().then_some(self.text.as_str())
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn from_utf16(text: &str, offset: usize) -> usize {
        let mut units = 0;
        for (index, ch) in text.char_indices() {
            if units >= offset {
                return index;
            }
            units += ch.len_utf16();
        }
        text.len()
    }

    fn utf16_range(&self, range: &Range<usize>) -> Range<usize> {
        self.text[..range.start].encode_utf16().count()
            ..self.text[..range.end].encode_utf16().count()
    }

    fn byte_range(&self, range: Range<usize>) -> Range<usize> {
        Self::from_utf16(&self.text, range.start)
            ..Self::from_utf16(&self.text, range.end.max(range.start))
    }

    fn replace(&mut self, range: Option<Range<usize>>, text: &str) -> Range<usize> {
        let range = range
            .map(|r| self.byte_range(r))
            .or_else(|| self.marked.take())
            .unwrap_or_else(|| self.selection.clone());
        let text = text.replace(['\r', '\n', '\t'], " ");
        let end = range.start + text.len();
        let start = range.start;
        self.text.replace_range(range, &text);
        self.selection = end..end;
        self.marked = None;
        start..end
    }
}

impl EntityInputHandler for NameInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.byte_range(range);
        *adjusted = Some(self.utf16_range(&range));
        Some(self.text[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.utf16_range(&self.selection),
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|range| self.utf16_range(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace(range, text);
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inserted = self.replace(range, text);
        if let Some(selection) = selection {
            let text = &self.text[inserted.clone()];
            self.selection = inserted.start + Self::from_utf16(text, selection.start)
                ..inserted.start + Self::from_utf16(text, selection.end.max(selection.start));
        }
        self.marked = (!inserted.is_empty()).then_some(inserted);
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for NameInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        div()
            .id("device-name-input")
            .track_focus(&self.focus)
            .tab_stop(true)
            .cursor(gpui::CursorStyle::IBeam)
            .rounded_md()
            .border_1()
            .border_color(rgb(0xd7dfe6))
            .focus(|style| style.border_color(rgb(0x245de0)))
            .px_2()
            .py_1()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.focus.is_focused(window) {
                        this.focus.focus(window, cx);
                        this.selection = 0..this.text.len();
                        window.notify_text_selection_changed(&this.focus);
                        cx.notify();
                    }
                }),
            )
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if this.marked.is_some() {
                    return;
                }
                let key = &event.keystroke;
                let shortcut = key.modifiers.control || key.modifiers.platform;
                let start = this.selection.start;
                let end = this.selection.end;
                let previous = this.text[..start]
                    .char_indices()
                    .next_back()
                    .map_or(0, |(i, _)| i);
                let next = end + this.text[end..].chars().next().map_or(0, char::len_utf8);
                match (shortcut, key.key.as_str()) {
                    (true, "a") => this.selection = 0..this.text.len(),
                    (true, "v") => {
                        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                            this.replace(None, &text);
                        }
                    }
                    (false, "backspace") => {
                        if start == end {
                            this.selection = previous..end;
                        }
                        this.replace(None, "");
                    }
                    (false, "delete") => {
                        if start == end {
                            this.selection = start..next;
                        }
                        this.replace(None, "");
                    }
                    (false, "left") => {
                        let pos = if start == end { previous } else { start };
                        this.selection = pos..pos;
                    }
                    (false, "right") => {
                        let pos = if start == end { next } else { end };
                        this.selection = pos..pos;
                    }
                    (false, "home") => this.selection = 0..0,
                    (false, "end") => this.selection = this.text.len()..this.text.len(),
                    _ => return,
                }
                cx.stop_propagation();
                window.notify_text_input_changed(&this.focus);
                cx.notify();
            }))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        let input = entity.read(cx);
                        let focus = input.focus.clone();
                        let focused = focus.is_focused(window);
                        let placeholder = input.text.is_empty();
                        let text: SharedString = if placeholder {
                            "留空使用默认名称".into()
                        } else {
                            input.text.clone().into()
                        };
                        let selection = input.selection.clone();
                        let marked = input.marked.clone();
                        let style = window.text_style();
                        let run = TextRun {
                            len: text.len(),
                            font: style.font(),
                            color: if placeholder {
                                rgb(0x526274).into()
                            } else {
                                style.color
                            },
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let line = window
                            .text_system()
                            .shape_line(text, px(14.0), &[run], None);
                        window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);
                        let x = |index| {
                            if placeholder {
                                px(0.0)
                            } else {
                                line.x_for_index(index)
                            }
                        };
                        let caret = x(selection.end);
                        let origin = point(
                            bounds.left() - (caret - bounds.size.width + px(2.0)).max(px(0.0)),
                            bounds.top(),
                        );
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            if focused && !selection.is_empty() {
                                let start = x(selection.start);
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(origin.x + start, origin.y),
                                        size(caret - start, bounds.size.height),
                                    ),
                                    rgb(0xcfe0ff),
                                ));
                            }
                            let _ = line.paint(
                                origin,
                                bounds.size.height,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                            if let Some(range) = marked {
                                let start = x(range.start);
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(origin.x + start, bounds.bottom() - px(2.0)),
                                        size(x(range.end) - start, px(1.0)),
                                    ),
                                    rgb(0x245de0),
                                ));
                            }
                            if focused && selection.is_empty() {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(origin.x + caret, origin.y + px(3.0)),
                                        size(px(1.0), bounds.size.height - px(6.0)),
                                    ),
                                    rgb(0x245de0),
                                ));
                            }
                        });
                    },
                )
                .w_full()
                .h(px(26.0)),
            )
    }
}
