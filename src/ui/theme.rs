//! Colours made from those of the terminal, so that the program looks at home in any theme, light or dark.

use std::cell::Cell;
use std::fs::File;
use std::io::{IsTerminal, Read, Write};
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use ratatui::style::Color;
use rustix::event::{PollFd, PollFlags, Timespec, poll};

type Rgb = [u8; 3];

#[derive(Clone, Copy)]
pub struct Theme {
    /// The background, and what stands out from it a little: bars and panes.
    pub base: Color,
    pub side: Color,
    pub hover: Color,
    pub selected: Color,
    pub rule: Color,
    pub text: Color,
    pub muted: Color,
    /// What is active, marked or safe.
    pub mint: Color,
    /// What needs a look.
    pub gold: Color,
    /// Keys and amounts.
    pub blue: Color,
    pub red: Color,
    /// Text on one of the colours above.
    pub ink: Color,
}

// Match the built-in workbench palette on terminals with true colour but no OSC replies.
const WORKBENCH: Theme = Theme {
    base: Color::Rgb(16, 20, 28),
    ink: Color::Rgb(16, 20, 28),
    hover: Color::Rgb(34, 38, 46),
    side: Color::Rgb(23, 28, 37),
    rule: Color::Rgb(50, 60, 76),
    text: Color::Rgb(218, 225, 236),
    muted: Color::Rgb(135, 149, 171),
    mint: Color::Rgb(114, 224, 185),
    gold: Color::Rgb(251, 193, 110),
    blue: Color::Rgb(145, 180, 255),
    red: Color::Rgb(250, 135, 142),
    selected: Color::Rgb(34, 61, 61),
};

/// For a terminal that does not tell its colours.
const PLAIN: Theme = Theme {
    base: Color::Reset,
    side: Color::Reset,
    hover: Color::Reset,
    selected: Color::DarkGray,
    rule: Color::DarkGray,
    text: Color::Reset,
    muted: Color::Gray,
    mint: Color::Cyan,
    gold: Color::Yellow,
    blue: Color::Blue,
    red: Color::Red,
    ink: Color::Black,
};

impl Theme {
    /// False when the terminal did not tell its colours: then there are only the accents themselves.
    pub fn has_shades(&self) -> bool {
        matches!(self.base, Color::Rgb(..))
    }

    /// The background with some of an accent in it.
    pub fn tint(&self, accent: Color, percent: u16) -> Color {
        mixed(self.base, accent, percent)
    }

    pub fn shade(&self, percent: u16) -> Color {
        if self.has_shades() { self.tint(self.text, percent) } else { self.base }
    }
}

/// `from` with some of `to` in it, or just `to` when they are not known as amounts of light.
pub fn mixed(from: Color, to: Color, percent: u16) -> Color {
    match (from, to) {
        (Color::Rgb(a, b, c), Color::Rgb(x, y, z)) => color(mix([a, b, c], [x, y, z], percent.min(100))),
        _ => to,
    }
}

thread_local! {
    static THEME: Cell<Theme> = const { Cell::new(PLAIN) };
}

pub fn get() -> Theme {
    THEME.get()
}

/// Asks the terminal for its colours. It has to be in raw mode, and nothing else may read from it yet.
pub fn init() {
    let theme = match std::env::var("SLD_THEME").as_deref() {
        Ok("default") => WORKBENCH,
        Ok("ansi") => PLAIN,
        _ => ask().as_deref().and_then(read).unwrap_or_else(|| match std::env::var("COLORTERM").as_deref() {
            Ok("truecolor" | "24bit") => WORKBENCH,
            _ => PLAIN,
        }),
    };
    THEME.set(theme);
}

fn mix(a: Rgb, b: Rgb, percent: u16) -> Rgb {
    std::array::from_fn(|i| ((u16::from(a[i]) * (100 - percent) + u16::from(b[i]) * percent) / 100) as u8)
}

fn color([r, g, b]: Rgb) -> Color {
    Color::Rgb(r, g, b)
}

fn from_colors(text: Rgb, base: Rgb, [red, gold, blue, mint]: [Rgb; 4]) -> Theme {
    let shade = |percent| color(mix(base, text, percent));
    Theme {
        base: color(base),
        side: shade(5),
        hover: shade(9),
        selected: shade(16),
        rule: shade(20),
        text: color(text),
        muted: shade(65),
        mint: color(mint),
        gold: color(gold),
        blue: color(blue),
        red: color(red),
        ink: color(base),
    }
}

/// The last question is one that every terminal answers, so that there is no need to wait for the ones it does not.
const QUESTIONS: &[u8] =
    b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b]4;1;?\x1b\\\x1b]4;3;?\x1b\\\x1b]4;4;?\x1b\\\x1b]4;6;?\x1b\\\x1b[c";

/// On macOS `poll` does not work with `/dev/tty`, only with the terminal's own device, which stdin has open.
fn tty() -> Option<File> {
    if cfg!(target_os = "macos") {
        let stdin = std::io::stdin();
        return stdin.is_terminal().then(|| stdin.as_fd().try_clone_to_owned().ok()).flatten().map(File::from);
    }
    File::options().read(true).write(true).open("/dev/tty").ok()
}

fn ask() -> Option<Vec<u8>> {
    let mut tty = tty()?;
    tty.write_all(QUESTIONS).ok()?;
    let (mut answer, end) = (vec![], Instant::now() + Duration::from_secs(1));
    loop {
        let left = end.checked_duration_since(Instant::now())?;
        let left = Timespec { tv_sec: left.as_secs() as i64, tv_nsec: left.subsec_nanos().into() };
        if poll(&mut [PollFd::new(&tty, PollFlags::IN)], Some(&left)).ok()? == 0 {
            return None;
        }
        let mut part = [0; 512];
        let n = tty.read(&mut part).ok().filter(|n| *n > 0)?;
        answer.extend(&part[..n]);
        // The answer to the last question: ESC [ ? … c
        if let Some(i) = answer.windows(3).rposition(|w| w == b"\x1b[?")
            && answer[i..].contains(&b'c')
        {
            return Some(answer);
        }
    }
}

/// Takes `ESC ] 11 ; rgb:1111/2222/3333` and the like out of the answers.
fn read(answer: &[u8]) -> Option<Theme> {
    let text = String::from_utf8_lossy(answer);
    let find = |what: &str| -> Option<Rgb> {
        let (_, rest) = text.split_once(&format!("\x1b]{what};rgb:"))?;
        let mut parts = rest.split(['/', '\x1b', '\x07']).map(|p| {
            // One to four digits, and the first two are enough.
            let digits = p.get(..2).or(p.get(..1))?;
            let n = u8::from_str_radix(digits, 16).ok()?;
            Some(if digits.len() == 1 { n * 17 } else { n })
        });
        Some([parts.next()??, parts.next()??, parts.next()??])
    };
    let (text, base) = (find("10")?, find("11")?);
    // Terminals that tell only these two get accents that can be read on their background.
    let bright = |c: Rgb| c.iter().map(|v| u32::from(*v)).sum::<u32>();
    let accents: [Rgb; 4] = if bright(text) > bright(base) {
        [[250, 135, 142], [251, 193, 110], [145, 180, 255], [114, 224, 185]]
    } else {
        [[160, 34, 73], [130, 71, 0], [49, 85, 130], [0, 93, 71]]
    };
    let names = ["4;1", "4;3", "4;4", "4;6"];
    Some(from_colors(text, base, std::array::from_fn(|i| find(names[i]).unwrap_or(accents[i]))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_answers_of_terminals() {
        let all =
            b"\x1b]10;rgb:ffff/ffff/ffff\x1b\\\x1b]11;rgb:0000/0000/0000\x07\x1b]4;6;rgb:12/34/56\x1b\\\x1b[?62;c";
        let t = read(all).unwrap();
        assert_eq!((t.text, t.base), (Color::Rgb(255, 255, 255), Color::Rgb(0, 0, 0)));
        assert_eq!(t.mint, Color::Rgb(0x12, 0x34, 0x56));
        assert_eq!(t.gold, Color::Rgb(251, 193, 110), "not told");
        assert_eq!(t.selected, Color::Rgb(40, 40, 40));
        assert!(read(b"\x1b[?62;c").is_none());
        assert!(read(b"\x1b]10;rgb:\xff/zz\x1b\\\x1b]11;rgb:1").is_none());
    }
}
