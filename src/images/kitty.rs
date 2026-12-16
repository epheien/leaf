use ratatui::{
    style::Color,
    text::{Line, Span},
};
use std::{
    env,
    io::{self, Write},
    process::Command,
};

pub(crate) const PLACEHOLDER: char = '\u{10eeee}';
// Row and column indices from the Kitty graphics protocol's rowcolumn-diacritics.txt.
const MARKS: &[u16] = &[
    0x0305, 0x030D, 0x030E, 0x0310, 0x0312, 0x033D, 0x033E, 0x033F, 0x0346, 0x034A, 0x034B, 0x034C,
    0x0350, 0x0351, 0x0352, 0x0357, 0x035B, 0x0363, 0x0364, 0x0365, 0x0366, 0x0367, 0x0368, 0x0369,
    0x036A, 0x036B, 0x036C, 0x036D, 0x036E, 0x036F, 0x0483, 0x0484, 0x0485, 0x0486, 0x0487, 0x0592,
    0x0593, 0x0594, 0x0595, 0x0597, 0x0598, 0x0599, 0x059C, 0x059D, 0x059E, 0x059F, 0x05A0, 0x05A1,
    0x05A8, 0x05A9, 0x05AB, 0x05AC, 0x05AF, 0x05C4, 0x0610, 0x0611, 0x0612, 0x0613, 0x0614, 0x0615,
    0x0616, 0x0617, 0x0657, 0x0658, 0x0659, 0x065A, 0x065B, 0x065D, 0x065E, 0x06D6, 0x06D7, 0x06D8,
    0x06D9, 0x06DA, 0x06DB, 0x06DC, 0x06DF, 0x06E0, 0x06E1, 0x06E2, 0x06E4, 0x06E7, 0x06E8, 0x06EB,
    0x06EC, 0x0730, 0x0732, 0x0733, 0x0735, 0x0736, 0x073A, 0x073D, 0x073F, 0x0740, 0x0741, 0x0743,
    0x0745, 0x0747, 0x0749, 0x074A, 0x07EB, 0x07EC, 0x07ED, 0x07EE, 0x07EF, 0x07F0, 0x07F1, 0x07F3,
    0x0816, 0x0817, 0x0818, 0x0819, 0x081B, 0x081C, 0x081D, 0x081E, 0x081F, 0x0820, 0x0821, 0x0822,
    0x0823, 0x0825, 0x0826, 0x0827, 0x0829, 0x082A, 0x082B, 0x082C, 0x082D, 0x0951, 0x0953, 0x0954,
    0x0F82, 0x0F83, 0x0F86, 0x0F87, 0x135D, 0x135E, 0x135F, 0x17DD, 0x193A, 0x1A17, 0x1A75, 0x1A76,
    0x1A77, 0x1A78, 0x1A79, 0x1A7A, 0x1A7B, 0x1A7C, 0x1B6B, 0x1B6D, 0x1B6E, 0x1B6F, 0x1B70, 0x1B71,
    0x1B72, 0x1B73, 0x1CD0, 0x1CD1,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Transport {
    Direct,
    Herdr,
    Tmux,
}

impl Transport {
    pub(crate) fn detect() -> Option<Self> {
        let value = |name| env::var(name).unwrap_or_default();
        let term = value("TERM");
        let program = value("TERM_PROGRAM");
        let herdr = value("HERDR_ENV") == "1" || program == "herdr";
        let forced = value("LEAF_KITTY_IMAGES");
        // The placeholder's truecolor foreground identifies the image to Kitty.
        if forced == "0" || crossterm::style::Colored::ansi_color_disabled() {
            return None;
        }
        // TERM identifies the immediate multiplexer when tmux and Herdr are nested.
        let tmux = env::var_os("TMUX").is_some()
            && (!herdr
                || term.starts_with("tmux")
                || term.starts_with("screen")
                || program == "tmux");
        let known =
            |name: &str| matches!(name, "kitty" | "ghostty" | "xterm-kitty" | "xterm-ghostty");
        let mut supported = forced == "1"
            || herdr
            || known(&term)
            || known(&program)
            || env::var_os("KITTY_WINDOW_ID").is_some();
        if tmux {
            let mut command = Command::new("tmux");
            command.args(["display-message", "-p"]);
            if let Some(pane) = env::var_os("TMUX_PANE") {
                command.arg("-t").arg(pane);
            }
            let output = command
                .arg("#{allow-passthrough} #{client_termname}")
                .output()
                .ok()?;
            let response = std::str::from_utf8(&output.stdout).ok()?;
            let mut fields = response.split_whitespace();
            if !output.status.success() || !matches!(fields.next(), Some("on" | "all")) {
                return None;
            }
            supported |= fields.next().is_some_and(known);
            supported.then_some(Self::Tmux)
        } else if herdr {
            Some(Self::Herdr)
        } else {
            supported.then_some(Self::Direct)
        }
    }

    fn command(self, out: &mut impl Write, body: &str) -> io::Result<()> {
        // The only ESC bytes in our APC are its opening and closing delimiters.
        match self {
            Self::Direct | Self::Herdr => write!(out, "\x1b_G{body}\x1b\\"),
            Self::Tmux => write!(out, "\x1bPtmux;\x1b\x1b_G{body}\x1b\x1b\\\x1b\\"),
        }
    }

    pub(super) fn upload(self, out: &mut impl Write, id: u32, png: &[u8]) -> io::Result<()> {
        // Each complete chunk encodes to 4096 base64 bytes without padding.
        let mut chunks = png.chunks(3072).peekable();
        let mut first = true;
        while let Some(chunk) = chunks.next() {
            let more = u8::from(chunks.peek().is_some());
            let data = crate::clipboard::base64_encode(chunk);
            let header = if first {
                format!("a=t,t=d,f=100,i={id},")
            } else {
                String::new()
            };
            self.command(out, &format!("{header}q=2,m={more};{data}"))?;
            first = false;
        }
        Ok(())
    }

    pub(super) fn place(
        self,
        out: &mut impl Write,
        id: u32,
        (cols, rows): (u16, u16),
    ) -> io::Result<()> {
        self.command(out, &format!("a=p,U=1,q=2,i={id},p=1,c={cols},r={rows}"))
    }

    pub(super) fn delete(self, out: &mut impl Write, id: u32) -> io::Result<()> {
        self.command(out, &format!("a=d,d=I,q=2,i={id}"))
    }
}

/// Recover the source column and row after wrapping and popup clipping.
pub(super) fn coordinates(symbol: &str) -> Option<(u16, u16)> {
    let mut marks = symbol.strip_prefix(PLACEHOLDER)?.chars();
    let mut index = || {
        let mark = u16::try_from(marks.next()?).ok()?;
        MARKS.binary_search(&mark).ok().map(|i| i as u16)
    };
    let row = index()?;
    Some((index()?, row))
}

pub(super) fn cell_pixels() -> (u16, u16) {
    crossterm::terminal::window_size()
        .ok()
        .and_then(|s| {
            let w = s.width.checked_div(s.columns)?;
            let h = s.height.checked_div(s.rows)?;
            (w > 0 && h > 0).then_some((w, h))
        })
        .unwrap_or((8, 16))
}

pub(super) fn grid((w, h): (u32, u32), (cw, ch): (u16, u16), width: usize) -> (u16, u16) {
    let cols = width.clamp(1, MARKS.len()) as f64;
    let scale = (cols * f64::from(cw) / f64::from(w))
        .min(64.0 * f64::from(ch) / f64::from(h))
        .min(1.0);
    (
        (f64::from(w) * scale / f64::from(cw))
            .ceil()
            .clamp(1.0, cols) as u16,
        (f64::from(h) * scale / f64::from(ch))
            .ceil()
            .clamp(1.0, 64.0) as u16,
    )
}

pub(super) fn rows(id: u32, (cols, rows): (u16, u16)) -> Vec<Line<'static>> {
    let [_, r, g, b] = id.to_be_bytes();
    (0..usize::from(rows))
        .map(|row| {
            let row_mark = char::from_u32(MARKS[row].into()).unwrap();
            let mut text = String::new();
            for &mark in &MARKS[..usize::from(cols)] {
                text.push(PLACEHOLDER);
                text.push(row_mark);
                text.push(char::from_u32(mark.into()).unwrap());
            }
            Line::from(Span::styled(text, Color::Rgb(r, g, b)))
        })
        .collect()
}
