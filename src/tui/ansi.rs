//! A captured terminal line (`tmux capture-pane -e`) as styled text. Only
//! colour and attribute codes (SGR, `ESC [ … m`) appear there; any other
//! escape sequence is dropped.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

pub fn line(raw: &str) -> Line<'static> {
    let mut spans = Vec::new();
    let mut style = Style::new();
    let mut text = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            text.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                let mut params = String::new();
                let mut fin = None;
                for c in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&c) {
                        fin = Some(c);
                        break;
                    }
                    params.push(c);
                }
                if fin == Some('m') {
                    if !text.is_empty() {
                        spans.push(Span::styled(std::mem::take(&mut text), style));
                    }
                    style = sgr(style, &params);
                }
            }
            // OSC (a hyperlink, a title): up to BEL or ESC \.
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\x07' || (c == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    if !text.is_empty() {
        spans.push(Span::styled(text, style));
    }
    Line::from(spans)
}

/// Applies one SGR sequence's parameters, such as `1;38;5;208`.
fn sgr(mut style: Style, params: &str) -> Style {
    let n: Vec<u16> = params.split([';', ':']).map(|p| p.parse().unwrap_or(0)).collect();
    let mut i = 0;
    while i < n.len() {
        match n[i] {
            0 => style = Style::new(),
            1 => style = style.add_modifier(Modifier::BOLD),
            2 => style = style.add_modifier(Modifier::DIM),
            3 => style = style.add_modifier(Modifier::ITALIC),
            4 => style = style.add_modifier(Modifier::UNDERLINED),
            7 => style = style.add_modifier(Modifier::REVERSED),
            9 => style = style.add_modifier(Modifier::CROSSED_OUT),
            22 => style = style.remove_modifier(Modifier::BOLD | Modifier::DIM),
            23 => style = style.remove_modifier(Modifier::ITALIC),
            24 => style = style.remove_modifier(Modifier::UNDERLINED),
            27 => style = style.remove_modifier(Modifier::REVERSED),
            29 => style = style.remove_modifier(Modifier::CROSSED_OUT),
            c @ (30..=37 | 90..=97) => style = style.fg(basic(c % 10, c >= 90)),
            c @ (40..=47 | 100..=107) => style = style.bg(basic(c % 10, c >= 100)),
            39 => style.fg = None,
            49 => style.bg = None,
            c @ (38 | 48) => {
                let color = match n.get(i + 1) {
                    Some(5) => n.get(i + 2).map(|&v| (Color::Indexed(v as u8), 2)),
                    Some(2) if i + 4 < n.len() => Some((Color::Rgb(n[i + 2] as u8, n[i + 3] as u8, n[i + 4] as u8), 4)),
                    _ => None,
                };
                if let Some((color, used)) = color {
                    style = if c == 38 { style.fg(color) } else { style.bg(color) };
                    i += used;
                }
            }
            _ => {}
        }
        i += 1;
    }
    style
}

fn basic(n: u16, bright: bool) -> Color {
    let colors =
        [Color::Black, Color::Red, Color::Green, Color::Yellow, Color::Blue, Color::Magenta, Color::Cyan, Color::Gray];
    let bright_colors = [
        Color::DarkGray,
        Color::LightRed,
        Color::LightGreen,
        Color::LightYellow,
        Color::LightBlue,
        Color::LightMagenta,
        Color::LightCyan,
        Color::White,
    ];
    if bright {
        bright_colors[n as usize]
    } else {
        colors[n as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_attributes_and_other_escapes() {
        let l =
            line("\x1b[1;32m❯\x1b[0m hi \x1b[38;5;208mo\x1b[48;2;1;2;3mx\x1b[39;49m.\x1b]8;;http://x\x1b\\link\x1b[2K");
        let parts: Vec<(&str, Style)> = l.spans.iter().map(|s| (s.content.as_ref(), s.style)).collect();
        assert_eq!(parts[0], ("❯", Style::new().fg(Color::Green).add_modifier(Modifier::BOLD)));
        assert_eq!(parts[1], (" hi ", Style::new()));
        assert_eq!(parts[2], ("o", Style::new().fg(Color::Indexed(208))));
        assert_eq!(parts[3], ("x", Style::new().fg(Color::Indexed(208)).bg(Color::Rgb(1, 2, 3))));
        assert_eq!(parts[4], (".link", Style::new()), "OSC and other CSI are dropped");
        assert_eq!(line("plain").spans.len(), 1);
        assert_eq!(line("\x1b[97;101mz").spans[0].style, Style::new().fg(Color::White).bg(Color::LightRed));
    }
}
