//! Forms that hold secrets: reading a field's text, and drawing it, a `*` for
//! each character unless it is asked to show them. hodl draws these itself
//! because `hjkl_editor_tui::form` has no masked field.

use crossterm::event::KeyCode;
use hjkl_form::{
    Field,
    Form,
    FormMode,
    TextFieldEditor,
};
use ratatui::buffer::Buffer;
use ratatui::layout::{
    Alignment,
    Rect,
};
use ratatui::style::{
    Color,
    Modifier,
    Style,
};
use ratatui::text::{
    Line,
    Span,
};
use ratatui::widgets::{
    Paragraph,
    Widget,
};
use zeroize::Zeroizing;

/// The key that shows the focused field, and hides it again.
pub(crate) const REVEAL_KEY: KeyCode = KeyCode::F(2);
/// [`REVEAL_KEY`] as the screen names it.
pub(crate) const REVEAL_KEY_NAME: &str = "F2";

/// The first row and column of a field that are on screen.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Scroll {
    row: usize,
    col: usize,
}

/// The text of `field` as its `text()` gives it, read straight into one buffer
/// that is wiped on drop.
pub(crate) fn secret_text(field: &TextFieldEditor) -> Zeroizing<String> {
    // Shares the editor's text rather than copying it.
    let rope = field.buffer().rope();
    // Sized at once: growing it would leave copies behind.
    let mut text = Zeroizing::new(String::with_capacity(rope.len_bytes()));
    // A single-line field submits its first line alone.
    let single = field.rows <= 1;
    text.extend(rope.chars().take_while(|&c| !(single && c == '\n')));
    text
}

/// Draw the text of `field` into `area`, a `*` for each character unless
/// `reveal`. `scroll` moves no further than it takes to keep the cursor in
/// view. Returns the cursor's cell.
pub(crate) fn draw_secret(
    buf: &mut Buffer,
    area: Rect,
    field: &mut TextFieldEditor,
    reveal: bool,
    scroll: &mut Scroll,
) -> Option<(u16, u16)> {
    if area.is_empty() {
        return None;
    }
    // The bounds of the editor's motions.
    field.set_viewport_width(area.width);
    field.set_viewport_height(area.height);
    let (width, height) = (usize::from(area.width), usize::from(area.height));
    let (row, col) = field.cursor();
    // Shares the editor's text rather than copying it.
    let rope = field.buffer().rope();
    // A single-line field submits its first line alone, so no other is drawn.
    let lines = if field.rows <= 1 { 1 } else { rope.len_lines() };
    let row = row.min(lines - 1);
    let line = |row: usize| rope.line(row).chars().take_while(|&c| c != '\n');
    let cells = |c: char| if reveal { char_width(c) } else { 1 };
    // The cells from column `from` to the cursor.
    let before = |from: usize| -> usize {
        line(row)
            .skip(from)
            .take(col.saturating_sub(from))
            .map(cells)
            .sum()
    };

    scroll.row = scroll.row.min(row).max((row + 1).saturating_sub(height));
    scroll.col = scroll.col.min(col);
    while scroll.col < col && before(scroll.col) >= width {
        scroll.col += 1;
    }

    for (y, at) in (area.top()..area.bottom()).zip(scroll.row..lines) {
        let shown = line(at).skip(scroll.col).take(width);
        // Sized at once: growing it would leave copies behind.
        let mut text = Zeroizing::new(String::with_capacity(4 * width));
        if reveal {
            text.extend(shown);
        } else {
            text.extend(shown.map(|_| '*'));
        }
        buf.set_stringn(area.x, y, text.as_str(), width, Style::default());
    }

    let x = u16::try_from(before(scroll.col)).ok()?;
    let y = u16::try_from(row - scroll.row).ok()?;
    (x < area.width).then(|| (area.x + x, area.y + y))
}

/// The cells a terminal gives `c`.
fn char_width(c: char) -> usize {
    if c.is_control() {
        return 0;
    }
    Span::raw(&*c.encode_utf8(&mut [0; 4])).width()
}

fn body_rows(field: &Field) -> u16 {
    match field {
        Field::MultiLineText(f) => f.rows.max(1),
        Field::SingleLineText(_) | Field::Select(_) | Field::Checkbox(_) | Field::Submit(_) => 1,
    }
}

/// Draw `form` into `area`, laid out as `hjkl_editor_tui::form` lays one out,
/// with every text field masked but the focused one when `reveal`. The blank
/// lines are left out where the form is too tall with them. Returns the
/// cursor's cell.
pub(crate) fn draw_form(
    buf: &mut Buffer,
    area: Rect,
    form: &mut Form,
    reveal: bool,
    scroll: &mut Vec<Scroll>,
) -> Option<(u16, u16)> {
    let focused = form.focused();
    let insert = form.mode == FormMode::Insert;
    scroll.resize(form.fields.len(), Scroll::default());

    // The title, then a label, a body and any error for each field, with a
    // blank line between each of these.
    let title_rows = usize::from(form.title.is_some());
    let needed = 2 * title_rows
        + form
            .fields
            .iter()
            .map(|f| 1 + usize::from(body_rows(f)) + usize::from(f.meta().error.is_some()))
            .sum::<usize>()
        + form.fields.len().saturating_sub(1);
    let gap = u16::from(needed <= usize::from(area.height));

    let bottom = area.bottom();
    let row_at = |y| Rect::new(area.x, y, area.width, 1);
    let mut y = area.y;
    if let Some(title) = &form.title
        && y < bottom
    {
        Paragraph::new(title.as_str())
            .style(Style::default().add_modifier(Modifier::BOLD))
            .render(row_at(y), buf);
        y = y.saturating_add(1 + gap);
    }

    let mut cursor = None;
    for (idx, (field, scroll)) in form.fields.iter_mut().zip(scroll).enumerate() {
        if y >= bottom {
            break;
        }
        let focus = idx == focused;
        let shown = reveal && focus;

        let meta = field.meta();
        let mut label = format!(
            "{}{}{}",
            if focus { "> " } else { "  " },
            if meta.required { "*" } else { "" },
            meta.label
        );
        if focus && field.is_text() {
            let what = if shown { "hides" } else { "shows" };
            label = format!("{label}  ({REVEAL_KEY_NAME} {what})");
        }
        let style = if focus {
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        Paragraph::new(label).style(style).render(row_at(y), buf);
        y = y.saturating_add(1);
        if y >= bottom {
            break;
        }

        let body = Rect::new(
            area.x.saturating_add(2),
            y,
            area.width.saturating_sub(2),
            body_rows(field).min(bottom - y),
        );
        match field {
            Field::SingleLineText(f) | Field::MultiLineText(f) => {
                let empty = f.buffer().rope().len_chars() == 0;
                let at = draw_secret(buf, body, f, shown, scroll);
                if empty
                    && !(focus && insert)
                    && let Some(placeholder) = &f.meta.placeholder
                {
                    Paragraph::new(placeholder.as_str())
                        .style(
                            Style::default()
                                .fg(Color::DarkGray)
                                .add_modifier(Modifier::ITALIC),
                        )
                        .render(body, buf);
                }
                if focus {
                    cursor = at;
                }
            }
            Field::Select(s) => {
                Paragraph::new(format!("< {} >", s.selected().unwrap_or(""))).render(body, buf);
            }
            Field::Checkbox(c) => {
                let (mark, color) = if c.value {
                    ("[x]", Color::LightGreen)
                } else {
                    ("[ ]", Color::Gray)
                };
                Paragraph::new(format!("{mark} {}", c.meta.label))
                    .style(Style::default().fg(color))
                    .render(body, buf);
            }
            Field::Submit(s) => {
                let style = if focus {
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::Cyan)
                };
                let button = Span::styled(format!("[ {} ]", s.meta.label), style);
                Paragraph::new(Line::from(button))
                    .alignment(Alignment::Center)
                    .render(body, buf);
            }
        }
        y = y.saturating_add(body.height);

        if let Some(error) = &field.meta().error
            && y < bottom
        {
            Paragraph::new(format!("  {error}"))
                .style(Style::default().fg(Color::LightRed))
                .render(row_at(y), buf);
            y = y.saturating_add(1);
        }
        y = y.saturating_add(gap);
    }
    cursor
}

#[cfg(test)]
mod tests {
    use hjkl_form::{
        FieldMeta,
        Input,
        Key,
    };
    use zeroize::ZeroizeOnDrop;

    use super::*;

    fn row(buf: &Buffer, y: u16) -> String {
        (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()
    }

    #[test]
    fn a_secret_is_read_as_the_field_would_submit_it() {
        fn wipes<T: ZeroizeOnDrop>(_: &T) {}
        for (rows, expected) in [(1, "one"), (3, "one\ntwo")] {
            let mut field = TextFieldEditor::with_meta(FieldMeta::new("field"), rows);
            field.set_text("one\ntwo");
            let text = secret_text(&field);
            wipes(&text);
            assert_eq!(*text, expected);
            assert_eq!(*text, field.text());
        }
    }

    #[test]
    fn a_long_field_scrolls_with_the_cursor() {
        let area = Rect::new(0, 0, 10, 1);
        let mut field = TextFieldEditor::with_meta(FieldMeta::new("field"), 1);
        field.set_text("abcdefghijklmno");
        let mut scroll = Scroll::default();
        let mut draw = |field: &mut TextFieldEditor, reveal| {
            let mut buf = Buffer::empty(area);
            let cursor = draw_secret(&mut buf, area, field, reveal, &mut scroll);
            (row(&buf, 0), cursor)
        };
        assert_eq!(draw(&mut field, true), ("ghijklmno ".into(), Some((9, 0))));
        assert_eq!(draw(&mut field, false), ("********* ".into(), Some((9, 0))));
        // To the start of the line.
        field.handle_input(Input {
            key: Key::Char('0'),
            ..Input::default()
        });
        assert_eq!(draw(&mut field, true), ("abcdefghij".into(), Some((0, 0))));
    }

    #[test]
    fn each_line_of_a_field_is_masked_and_its_error_shown() {
        let mut field = TextFieldEditor::with_meta(FieldMeta::new("words"), 3);
        field.set_text("one\nthree");
        field.meta.error = Some("bad words".into());
        let mut form = Form::new().with_field(Field::MultiLineText(field));
        let area = Rect::new(0, 0, 30, 6);
        let mut buf = Buffer::empty(area);
        let cursor = draw_form(&mut buf, area, &mut form, false, &mut Vec::new());

        let rows: Vec<String> = (0..5).map(|y| row(&buf, y).trim_end().into()).collect();
        assert_eq!(
            rows,
            ["> words  (F2 shows)", "  ***", "  *****", "", "  bad words"]
        );
        assert_eq!(cursor, Some((7, 2)));
    }
}
