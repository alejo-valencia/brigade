//! The screen of the list and of a ticket: colored lines, keys and the mouse. It always runs in
//! tmux, so a few fixed sequences are enough.
use anyhow::{ensure, Result};
use std::{
    fmt,
    io::{stdin, stdout, Read, Write},
    time::Duration,
};

/// Red, green, blue.
pub type Color = (u8, u8, u8);
/// The brand: ink, paper and the core of the logo.
const INK: Color = (17, 24, 39);
const PAPER: Color = (243, 244, 246);
pub const CORE: Color = (234, 88, 12);
/// States. Each label has its own background, so it is readable on dark and on light terminals.
pub const GREEN: Color = (63, 185, 80);
pub const YELLOW: Color = (226, 170, 41);
pub const BLUE: Color = (88, 166, 255);
pub const RED: Color = (248, 81, 73);
pub const GRAY: Color = (75, 85, 99);
/// A command or a file name in a text.
pub const CODE: Color = (64, 140, 230);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Style {
    color: Option<Color>,
    back: Option<Color>,
    bold: bool,
    dim: bool,
}
/// One line of text with styles.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line(Vec<(Style, String)>);
impl Line {
    fn add(mut self, style: Style, text: impl Into<String>) -> Self {
        self.0.push((style, text.into()));
        self
    }
    pub fn text(self, text: impl Into<String>) -> Self {
        self.add(Style::default(), text)
    }
    pub fn bold(self, text: impl Into<String>) -> Self {
        let bold = true;
        self.add(
            Style {
                bold,
                ..Style::default()
            },
            text,
        )
    }
    pub fn dim(self, text: impl Into<String>) -> Self {
        let dim = true;
        self.add(
            Style {
                dim,
                ..Style::default()
            },
            text,
        )
    }
    pub fn color(self, color: Color, text: impl Into<String>) -> Self {
        let color = Some(color);
        self.add(
            Style {
                color,
                ..Style::default()
            },
            text,
        )
    }
    pub fn title(self, text: impl Into<String>) -> Self {
        let style = Style {
            color: Some(CORE),
            bold: true,
            ..Style::default()
        };
        self.add(style, text)
    }
    /// A state as a colored label.
    pub fn label(self, color: Color, text: &str) -> Self {
        let style = Style {
            color: Some(if color == GRAY { PAPER } else { INK }),
            back: Some(color),
            ..Style::default()
        };
        self.add(style, format!(" {text} "))
    }
    pub fn join(mut self, other: Self) -> Self {
        self.0.extend(other.0);
        self
    }
    pub fn width(&self) -> usize {
        self.0.iter().map(|(_, text)| columns(text)).sum()
    }
    /// Shorten the line at its end.
    pub fn cut(self, width: usize) -> Self {
        if self.width() <= width {
            return self;
        }
        let mut free = width.saturating_sub(1);
        let mut short = Self::default();
        for (style, text) in self.0 {
            let used: usize = columns(&text);
            if used <= free {
                free -= used;
                short.0.push((style, text));
                continue;
            }
            let mut part = String::new();
            for c in text.chars() {
                let wide = columns(c.encode_utf8(&mut [0; 4]));
                if wide > free {
                    break;
                }
                free -= wide;
                part.push(c);
            }
            short.0.push((style, format!("{}…", part.trim_end())));
            break;
        }
        short
    }
    /// Put a second part at the right edge. The first part gives way if both do not fit.
    pub fn right(self, right: Self, width: usize) -> Self {
        let left = self.cut(width.saturating_sub(right.width() + 1));
        let gap = width.saturating_sub(left.width() + right.width());
        left.text(" ".repeat(gap)).join(right)
    }
    #[cfg(test)]
    pub fn plain(&self) -> String {
        self.0.iter().map(|(_, text)| text.as_str()).collect()
    }
}
impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (style, text) in &self.0 {
            f.write_str("\x1b[0")?;
            if style.bold {
                f.write_str(";1")?;
            }
            if style.dim {
                f.write_str(";2")?;
            }
            if let Some((r, g, b)) = style.color {
                write!(f, ";38;2;{r};{g};{b}")?;
            }
            if let Some((r, g, b)) = style.back {
                write!(f, ";48;2;{r};{g};{b}")?;
            }
            write!(f, "m{text}")?;
        }
        f.write_str("\x1b[0m")
    }
}
/// The width of a text on the screen. Emoji and Asian characters use two columns.
pub fn columns(text: &str) -> usize {
    let wide = |c: char| match c as u32 {
        0..=0x1f | 0x7f..=0x9f | 0x300..=0x36f | 0x200b..=0x200f | 0xfe00..=0xfe0f => 0,
        0x1100..=0x115f | 0x2e80..=0xa4cf | 0xac00..=0xd7a3 | 0xf900..=0xfaff => 2,
        0xfe30..=0xfe6f | 0xff00..=0xff60 | 0xffe0..=0xffe6 | 0x1f300..=0x1faff => 2,
        _ => 1,
    };
    text.chars().map(wide).sum()
}
/// Break a text at its spaces. A longer text ends with a sign in its last line.
pub fn wrap(text: &str, width: usize, most: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let full = lines.len() == most;
        match lines.last_mut() {
            Some(line) if full || columns(line) + columns(word) < width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.into()),
        }
    }
    lines.iter().map(|l| cut(l, width)).collect()
}
pub fn cut(text: &str, width: usize) -> String {
    let line = Line::default().text(text.trim()).cut(width);
    line.0.into_iter().map(|(_, text)| text).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Up,
    Down,
    PageUp,
    PageDown,
    Enter,
    /// Escape or q.
    Leave,
    /// The row of a mouse click, from 0.
    Click(usize),
    WheelUp,
    WheelDown,
    /// Another key. If a person writes a text, all letters are such keys.
    Key(char),
    /// Delete the last letter.
    Back,
}
/// The first character of a text.
fn letter(input: &[u8]) -> Option<char> {
    let short = &input[..input.len().min(4)];
    let valid = match std::str::from_utf8(short) {
        Ok(text) => text,
        Err(e) => std::str::from_utf8(&short[..e.valid_up_to()]).ok()?,
    };
    valid.chars().next().filter(|c| !c.is_control())
}
/// The keys and mouse actions in the input of a terminal. `writes`: the person writes a text.
fn events(mut input: &[u8], writes: bool) -> Vec<Event> {
    let mut events = Vec::new();
    while let Some((first, rest)) = input.split_first() {
        let c = letter(input);
        input = rest;
        if let Some(c) = c.filter(|c| writes || !matches!(c, 'k' | 'j' | ' ' | 'q')) {
            input = &rest[c.len_utf8() - 1..];
            events.push(Event::Key(c));
            continue;
        }
        events.push(match first {
            0x7f | 0x08 => Event::Back,
            b'k' => Event::Up,
            b'j' => Event::Down,
            b' ' => Event::PageDown,
            b'q' => Event::Leave,
            b'\r' | b'\n' => Event::Enter,
            0x1b if !matches!(rest.first(), Some(b'[' | b'O')) => Event::Leave,
            0x1b => {
                let rest = &rest[1..];
                let Some(end) = rest.iter().position(|b| (0x40..=0x7e).contains(b)) else {
                    break;
                };
                input = &rest[end + 1..];
                let body = std::str::from_utf8(&rest[..end]).unwrap_or_default();
                match (rest[end], body) {
                    (b'A', _) => Event::Up,
                    (b'B', _) => Event::Down,
                    (b'~', "5") => Event::PageUp,
                    (b'~', "6") => Event::PageDown,
                    (b'M', body) => {
                        // Button; column; row. The first row is 1.
                        let mut parts = body.trim_start_matches('<').split(';');
                        let row = |row: &str| row.parse::<usize>().ok()?.checked_sub(1);
                        match (parts.next(), parts.nth(1).and_then(row)) {
                            (Some("0"), Some(row)) => Event::Click(row),
                            (Some("64"), _) => Event::WheelUp,
                            (Some("65"), _) => Event::WheelDown,
                            _ => continue,
                        }
                    }
                    _ => continue,
                }
            }
            _ => continue,
        });
    }
    events
}

/// The terminal, with its earlier state for the end.
pub struct Screen {
    before: libc::termios,
    shown: Vec<String>,
    size: (usize, usize),
    /// The person writes a text, so letters are not commands.
    pub writes: bool,
}
extern "C" fn resized(_: libc::c_int) {}
impl Screen {
    pub fn open() -> Result<Self> {
        let mut before = unsafe { std::mem::zeroed() };
        let terminal = unsafe { libc::tcgetattr(0, &mut before) } == 0;
        ensure!(terminal, "this command needs a terminal");
        let mut raw = before;
        unsafe {
            libc::cfmakeraw(&mut raw);
            libc::tcsetattr(0, libc::TCSANOW, &raw);
            // A new size ends the wait for a key.
            libc::signal(libc::SIGWINCH, resized as *const () as libc::sighandler_t);
        }
        // The second screen of a terminal has no history, so nothing can scroll away. Then: no
        // cursor, no line breaks at the edge, and mouse events.
        print!("\x1b[?1049h\x1b[?25l\x1b[?7l\x1b[?1000h\x1b[?1006h");
        Ok(Self {
            before,
            shown: Vec::new(),
            size: (0, 0),
            writes: false,
        })
    }
    /// Columns and rows.
    pub fn size(&self) -> (usize, usize) {
        let mut size: libc::winsize = unsafe { std::mem::zeroed() };
        unsafe { libc::ioctl(1, libc::TIOCGWINSZ, &mut size) };
        (size.ws_col.into(), size.ws_row.into())
    }
    /// Write the lines that are different now.
    pub fn show(&mut self, lines: &[Line]) -> Result<()> {
        let size = self.size();
        if size != self.size {
            self.size = size;
            self.shown.clear();
            print!("\x1b[0m\x1b[2J");
        }
        let lines: Vec<_> = lines.iter().take(size.1).map(Line::to_string).collect();
        let empty = String::new();
        for row in 0..lines.len().max(self.shown.len()) {
            let line = lines.get(row).unwrap_or(&empty);
            if self.shown.get(row) != Some(line) {
                print!("\x1b[{};1H\x1b[0m\x1b[K{line}", row + 1);
            }
        }
        self.shown = lines;
        Ok(stdout().flush()?)
    }
    /// Wait for keys and mouse actions. A new size of the terminal ends the wait too.
    pub fn events(&self, wait: Duration) -> Result<Vec<Event>> {
        let mut input = libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        };
        let wait = wait.as_millis().min(60_000) as libc::c_int;
        if unsafe { libc::poll(&mut input, 1, wait) } <= 0 {
            return Ok(Vec::new());
        }
        let mut bytes = [0; 1024];
        let read = stdin().lock().read(&mut bytes)?;
        ensure!(read > 0, "the terminal is closed");
        Ok(events(&bytes[..read], self.writes))
    }
}
impl Drop for Screen {
    fn drop(&mut self) {
        print!("\x1b[?1006l\x1b[?1000l\x1b[?7h\x1b[?25h\x1b[?1049l");
        let _ = stdout().flush();
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &self.before) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_gives_way_to_its_right_part() {
        let left = || Line::default().bold("ops ").dim("Find the cause");
        let right = Line::default().label(GREEN, "working");
        assert_eq!(
            left().right(right.clone(), 30).plain(),
            "ops Find the cause    working "
        );
        assert_eq!(left().right(right, 22).plain(), "ops Find th…  working ");
        assert_eq!(left().cut(4).plain(), "ops…");
        assert_eq!(columns("día 🎵"), 6);
        assert_eq!(cut("🎵🎵🎵", 4), "🎵…");
        assert_eq!(wrap("one two three four", 9, 2), ["one two", "three fo…"]);
    }

    #[test]
    fn keys_and_the_mouse_are_events() {
        use Event::*;
        assert_eq!(
            events(b"\x1b[A\x1bOBjk\x1b[5~\x1b[6~\r", false),
            [Up, Down, Down, Up, PageUp, PageDown, Enter]
        );
        // A press on row 12, its release, the wheel, and another button.
        let mouse = b"\x1b[<0;5;12M\x1b[<0;5;12m\x1b[<65;5;1M\x1b[<64;5;1M\x1b[<2;5;3M";
        assert_eq!(events(mouse, false), [Click(11), WheelDown, WheelUp]);
        assert_eq!(events(b"\x1b", true), [Leave]);
        assert_eq!(events(b"xq\x1b[", false), [Key('x'), Leave]);
        let text = [Key('j'), Key('ó'), Key(' '), Back, Enter];
        assert_eq!(events("jó \x7f\r".as_bytes(), true), text);
    }
}
