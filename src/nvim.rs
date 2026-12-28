//! A README drawn by Neovim, inside the pane.
//!
//! github.com sets a README in type of several sizes with pictures in it, and
//! a pane of text cannot. scaled_markdown.nvim can: it draws headings, math
//! and pictures as images the terminal shows. It is a Neovim plugin, so this
//! runs a Neovim with no terminal of its own and puts what it draws into
//! tui-core's `Canvas`.
//!
//! ## How
//!
//! `nvim --embed` speaks msgpack over its stdin and stdout. This attaches to
//! it the way a graphical Neovim does, and is told which cells to draw
//! (`grid_line`, `grid_scroll`, …). Two options to `nvim_ui_attach` make the
//! pictures work: `stdout_tty` has Neovim hand over what a plugin sends to the
//! terminal (`ui_send`, new in 0.12) instead of dropping it, and
//! `ext_termcolors` leaves the background the terminal's own.
//!
//! A plugin talks to the terminal as if it had all of it, so `ui_send` is read
//! rather than passed on: a picture is taken out with the cell it was for, a
//! question about the terminal is answered from what tui-core already asked
//! it, and the rest is dropped. What is left can only draw (`Canvas` checks).
//!
//! ## Whose plugin
//!
//! The user's own Neovim, with their own settings, when it has the plugin:
//! the README then looks as it does when they open one. Otherwise a Neovim
//! that shares nothing with theirs (`NVIM_APPNAME`), which fetches the plugin
//! once into its own folder. Without Neovim 0.12 there is neither, and the
//! pane stays the text it was showing all along (`markdown`).
//!
//! ## What a README can do here
//!
//! It is a stranger's text, opened read-only with modelines off. No key is
//! ever sent. What the pane's keys can do is a fixed list of commands: six ways to move the
//! cursor (`MOVE`), "put it here" (`TO_LINE`), "mark this" (`MARK`) and four things done to a
//! picture or a wide block (`Act`). They take numbers and no text, so nothing typed at the
//! pane can reach Neovim's command line or change the file.
//!
//! ## The row the keys are on
//!
//! It is a row of the screen, shaded once the pane has taken a key, and no cursor is drawn:
//! this is text to read. On a line it is the row Neovim's cursor is on. On a table too wide
//! for the window it is one the plugin drew where no line is, and `row.lua` keeps count.
//! Every command that moves it answers which bytes of which line are on the row now, or
//! what the drawn rows say. Which links are there, and where they lead, is worked out from
//! the text this program has (`doc::Map`), never asked of Neovim.
//!
//! Neovim shades the row and marks the link on it, and what the plugin draws over the text
//! hides both. So on a table and on wide code `Screen` does it again, over what was drawn.
//! It also puts an icon on the box of the code block the row is in, for `yy`.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::ops::Range;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rmpv::Value;
use tui_core::{nav::Action, Canvas, Paint};

/// How long a Neovim may take to be ready. Past it, the text stays.
const PATIENCE: Duration = Duration::from_secs(10);
/// And one that may be fetching the plugin first.
const FETCHING: Duration = Duration::from_secs(60);
/// How long a README with no picture is waited on for one. The plugin draws
/// headings a moment after the text, and swapping the pane before they are
/// there would show it without them.
const PICTURES: Duration = Duration::from_millis(500);
/// The longest a half-drawn frame is held back.
const HELD: Duration = Duration::from_millis(200);
/// The longest a key waits for the row to arrive where the keys before it sent it. Neovim
/// answers in milliseconds, except while the plugin draws pictures, and past this the
/// program would look hung.
const ARRIVING: Duration = Duration::from_millis(500);

/// Font Awesome's clone, from a Nerd Font as the tabs' icons are: what GitHub's copy button
/// shows. On a code block's box while the row is in it, since `yy` then copies the block.
const COPY: &str = "\u{f24d}";
/// How far left of the box's corner it is, with a blank on each side of it. Not beside the
/// corner: some fonts draw it wider than its cell, and it would run into the line there.
const COPY_FROM_CORNER: usize = 2;

/// Which Neovim draws READMEs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Setup {
    /// The user's, which has the plugin.
    Theirs,
    /// One of this program's own.
    Ours,
    /// None: text.
    Neither,
}

/// Found out by the first README and kept for the rest of the run.
static SETUP: Mutex<Setup> = Mutex::new(Setup::Theirs);

fn setup() -> Setup {
    SETUP.lock().map_or(Setup::Neither, |s| *s)
}

/// `from` did not work out, so the next one down is what there is.
fn give_up_on(from: Setup) {
    if let Ok(mut s) = SETUP.lock() {
        if *s == from {
            *s = match from {
                Setup::Theirs => Setup::Ours,
                _ => Setup::Neither,
            };
        }
    }
}

/// The settings of the Neovim that is this program's own.
const INIT: &str = include_str!("nvim.lua");

/// Run in Neovim once it is attached. It reports back as a notification,
/// because the user's settings may still be loading when it arrives.
const START: &str = r#"
local folder, reading = ...
local chan = vim.api.nvim_list_uis()[1].chan
local function say(what) vim.rpcnotify(chan, 'readme', what) end
local function start()
  if vim.fn.has 'nvim-0.12' == 0 then return say 'absent' end
  if not pcall(require, 'scaled_markdown') then return say 'absent' end
  -- A copy's pictures are beside the original. The name is of no file, so that nothing reads
  -- the original's text back over the copy's. Not before now: the copy has to be loaded.
  if folder ~= '' then
    local name = vim.fs.basename(vim.api.nvim_buf_get_name(0))
    pcall(vim.api.nvim_buf_set_name, 0, vim.fs.joinpath(folder, name))
  end
  for name, value in pairs {
    laststatus = 0, showtabline = 0, cmdheight = 0, ruler = false, showmode = false,
    showcmd = false, number = false, relativenumber = false, cursorline = false,
    signcolumn = 'no', foldcolumn = '0', statuscolumn = '', winbar = '', colorcolumn = '',
    list = false, wrap = true, linebreak = true, scrolloff = 0,
  } do
    pcall(vim.api.nvim_set_option_value, name, value, {})
  end
  vim.opt.fillchars:append { eob = ' ', vert = ' ' }
  -- Neovim wraps text at the edge of its window and nowhere else, so in a wide pane a
  -- paragraph ran on past the tables and the code, which the plugin holds to a width. An
  -- empty window on the right takes what is over. Not a narrower Neovim: a picture on the
  -- whole pane needs all of it.
  local document, spare = vim.api.nvim_get_current_win(), nil
  local function column()
    local over = vim.o.columns - reading - 1
    local there = spare and vim.api.nvim_win_is_valid(spare)
    if over < 1 then
      if there then vim.api.nvim_win_close(spare, true) end
      spare = nil
    elseif there then
      vim.api.nvim_win_set_width(spare, over)
    else
      local blank = vim.api.nvim_create_buf(false, true)
      spare = vim.api.nvim_open_win(blank, false, {
        split = 'right', win = document, width = over, style = 'minimal',
      })
      vim.wo[spare].winfixwidth = true
      vim.wo[spare].winhighlight = 'NormalNC:Normal,WinSeparator:Normal'
      vim.wo[document].winhighlight = 'WinSeparator:Normal'
    end
  end
  column()
  vim.api.nvim_create_autocmd('VimResized', { callback = column })
  local ok = pcall(vim.cmd, 'ScaledMarkdown enable')
  say(ok and 'ready' or 'absent')
end
if vim.v.vim_did_enter == 1 then
  vim.schedule(start)
else
  vim.api.nvim_create_autocmd('VimEnter', { once = true, callback = vim.schedule_wrap(start) })
end
"#;

/// Move the row the keys are on, or put a line at the top as a heading goes there in a
/// browser, and answer which row it is now. Both arguments are numbers: the file says which.
///
/// A row of the screen and not a line of the file: a paragraph is often one line, and the
/// links in it could not be reached; and a wide table is drawn where it has no lines at all.
const MOVE: &str = include_str!("row.lua");
/// What `MOVE` is told to put a line at the top.
const TO_LINE: u64 = 7;

/// Shade the row the cursor is on, or with 0 none. Answers the colors a shaded row and a
/// marked link have, -1 for none, since what the plugin draws over the text hides both and
/// `Screen` draws them again there.
///
/// The row and not its line, which is what 'cursorline' shades by itself: a paragraph is
/// often one line, and all of it lit says nothing about where `j` goes from.
const SHADE: &str = r#"
local on = ...
-- Where the settings show the source of the cursor's line, every line passed would turn
-- into its brackets and back.
vim.wo.concealcursor = 'nvic'
vim.wo.cursorlineopt = 'screenline'
-- A drawn row is no line, so Neovim cannot shade it (row.lua).
github_tui_lit = on == 1
vim.wo.cursorline = github_tui_lit and not github_tui_row
-- A theme can give a window colors of its own, and 'cursorline' is drawn in those.
local function behind(group, space)
  return vim.api.nvim_get_hl(space, { name = group, link = false }).bg
end
local own = vim.api.nvim_get_hl_ns { winid = 0 }
if own < 0 then own = vim.api.nvim_get_hl_ns {} end
return { behind('CursorLine', math.max(own, 0)) or behind('CursorLine', 0) or -1, behind('Visual', 0) or -1 }
"#;

/// Mark the bytes from one place to another as the link `enter` opens, or mark nothing
/// when the first line is 0. A table is drawn over the text and hides the mark: `Screen`
/// finds the link there by its words (`Words`).
///
/// By color and a line under it, never with a character: one more cell can wrap the
/// paragraph another way, under somebody who is only going along its links.
const MARK: &str = r#"
local line, from, to_line, to = ...
local marks = vim.api.nvim_create_namespace 'github-tui'
vim.api.nvim_buf_clear_namespace(0, marks, 0, -1)
if line > 0 then
  -- Made each time, since a colorscheme that loads late clears every group.
  local visual = vim.api.nvim_get_hl(0, { name = 'Visual', link = false })
  vim.api.nvim_set_hl(0, 'GithubTuiLink', {
    bg = visual.bg, reverse = visual.reverse, underline = true, bold = true,
  })
  vim.api.nvim_buf_set_extmark(0, marks, line - 1, from, {
    end_row = to_line - 1, end_col = to, hl_group = 'GithubTuiLink', priority = 10000,
    strict = false,
  })
end
"#;

/// Do one `Act` to what is in view, and answer what can be done now, as the bits of `Offers`.
///
/// Playing and the whole pane go to the first picture in view, and sideways to every wide
/// block there: at the end of a document the second of two can never be scrolled to be the
/// first. The other pictures are reached from the whole pane, where sideways goes along them.
///
/// The plugin has keys for these, but only while the cursor is on the line of the picture or
/// block, and a user can give them others. The pane shows no cursor, so this finds the thing
/// and calls what those keys call. That is no public interface: a version of the plugin that
/// has moved it is an error here, which is read as nothing on offer.
const ACT: &str = r#"
local act = ...
local core = 'scaled_markdown.core.'
local player = require(core .. 'image.animation_player')
local fullscreen = require(core .. 'image.picture_fullscreen')
local pan = require(core .. 'image.picture_pan')
local buf = vim.api.nvim_get_current_buf()
local is_full = vim.api.nvim_win_get_config(0).relative ~= ''
local top, bottom = vim.fn.line 'w0' - 1, vim.fn.line 'w$' - 1

-- What was in view when a picture got the whole pane, and which of them it is.
github_tui = github_tui or { pictures = {}, at = 1 }
local moving
local pictures, wide, seen = {}, {}, {}
local function add(key)
  if not seen[key] and pan.can_pan(buf, key) then wide[#wide + 1] = key end
  seen[key] = true
end
local function row_of(p) return p.source and p.source.row or p.row end
local placed = vim.list_extend({}, require(core .. 'render.image_placement_registry').list(buf))
table.sort(placed, function(a, b) return row_of(a) < row_of(b) end)
for _, p in ipairs(placed) do
  if row_of(p) >= top and row_of(p) <= bottom then
    if not moving and player.is_animated(p.image_id) then moving = p.image_id end
    if p.picture then
      pictures[#pictures + 1] = p.picture
      add(p.picture.source.path)
    end
  end
end
-- Wide code scrolls only in a plugin from 2026-12-24 on.
local scrolls_code, blocks = pcall(require, core .. 'window.pannable_block')
if scrolls_code then
  for row = top, bottom do
    local block = blocks.find(buf, row)
    if block then add(block.key) end
  end
end

local by = act == 3 and -1 or act == 4 and 1 or 0
if act == 1 and moving then
  player.toggle(moving)
elseif act == 2 and is_full then
  fullscreen.close()
  vim.o.cmdheight = 0
elseif act == 2 and pictures[1] then
  -- The plugin leaves the last row to the command line. With none, the document's own last
  -- row showed there, under the picture.
  vim.o.cmdheight = 1
  github_tui = { pictures = pictures, at = 1 }
  fullscreen.open(pictures[1])
elseif by ~= 0 and is_full then
  local at = math.max(1, math.min(github_tui.at + by, #github_tui.pictures))
  if at ~= github_tui.at then
    github_tui.at = at
    fullscreen.open(github_tui.pictures[at])
  end
elseif by ~= 0 then
  for _, key in ipairs(wide) do pan.step(buf, key, by) end
end
local sideways = is_full and #github_tui.pictures > 1 or not is_full and #wide > 0
return (moving and 1 or 0) + (#pictures > 0 and 2 or 0) + (sideways and 4 or 0) + (is_full and 8 or 0)
"#;

/// What can be done to a picture or a wide block in view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// Play or pause a video or a GIF.
    Play = 1,
    /// Show a picture on the whole pane, or go back to the document.
    Full = 2,
    /// Show more of the wide formulas, diagrams and code blocks on their left; from a
    /// picture on the whole pane, go to the one before it.
    Left = 3,
    Right = 4,
}

/// Which of them there is something in view for, as `ACT` answers it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Offers(u64);

impl Offers {
    const PLAY: u64 = 1;
    const PICTURE: u64 = 2;
    const WIDE: u64 = 4;
    const FULL: u64 = 8;

    pub fn has(self, act: Act) -> bool {
        let any = match act {
            Act::Play => Self::PLAY,
            Act::Full => Self::PICTURE | Self::FULL,
            Act::Left | Act::Right => Self::WIDE,
        };
        self.0 & any != 0
    }

    /// Whether a picture has the whole pane.
    pub fn full(self) -> bool {
        self.0 & Self::FULL != 0
    }
}

/// A stretch of the file: from the byte `from` of `line` up to the byte `to` of
/// `to_line`. Lines are counted from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spot {
    pub line: usize,
    pub from: usize,
    pub to_line: usize,
    pub to: usize,
}

/// A link in a table by what it says: the plugin draws a table over the text, so where the
/// link is written says nothing about where it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Words {
    pub text: String,
    /// How many times the row says the same before it.
    pub before: usize,
}

/// A row of the screen, as what of the file is on it: the bytes `from` to `to` of `line`,
/// both of them on it. Lines are counted from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub line: usize,
    pub from: usize,
    pub to: usize,
}

/// A row of the screen the plugin drew in the place of lines it hides, as it does with the
/// rows of a table that are too wide for the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drawn {
    /// The lines hidden there, from the first to the last of them, from 1.
    pub first: usize,
    pub last: usize,
    /// Its row of the window, from 0.
    pub row: usize,
    /// What each of the rows drawn there says, and which of them this is, from 0.
    pub rows: Vec<String>,
    pub nth: usize,
}

/// The row the keys are on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum At {
    Text(Place),
    Drawn(Drawn),
}

/// Where on the shaded row the marked link is, when Neovim's own mark is hidden there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shown {
    Words(Words),
    /// These bytes of what the row says.
    Bytes(Range<usize>),
}

/// The command line that opens `file` in Neovim, for a pane or a terminal.
fn argv(which: Setup, file: &Path) -> Option<Vec<String>> {
    let mut argv: Vec<String> = match which {
        Setup::Neither => return None,
        Setup::Theirs => vec!["nvim".into()],
        Setup::Ours => {
            let init = crate::runs::temp("init.lua", INIT)?;
            let init = init.to_string_lossy().into_owned();
            // Said rather than left for it to ask: the colors are picked as
            // the settings load, before an answer could be there.
            let [r, g, b] = tui_core::term_info().bg.map(u32::from);
            let light = r * 299 + g * 587 + b * 114 > 128_000;
            let background = format!("set background={}", if light { "light" } else { "dark" });
            [
                "env",
                "NVIM_APPNAME=github-tui",
                "nvim",
                "-u",
                &init,
                "--cmd",
                &background,
            ]
            .map(String::from)
            .to_vec()
        }
    };
    // Read-only, no swap file beside it and no trace in the user's history.
    argv.extend(["-R", "-n", "-i", "NONE"].map(String::from));
    for before in [
        "set nomodeline",
        // A long message would otherwise wait for an enter nobody can press.
        "silent! set messagesopt=wait:0,history:500",
    ] {
        argv.extend(["--cmd".into(), before.into()]);
    }
    argv.push(file.to_string_lossy().into_owned());
    Some(argv)
}

/// `file` in Neovim on the whole terminal, or `None` when text is what there
/// is. Only once a README has been drawn in a pane, which is what tells.
pub fn full_screen(file: &Path) -> Option<Vec<String>> {
    let mut argv = argv(setup(), file)?;
    for after in [
        "set linebreak nonumber norelativenumber nocursorline signcolumn=no",
        "ScaledMarkdown enable",
    ] {
        argv.extend(["-c".into(), after.into()]);
    }
    Some(argv)
}

/// One README being shown.
pub struct Reader {
    file: PathBuf,
    beside: Option<PathBuf>,
    size: (u16, u16),
    which: Setup,
    nvim: Option<Nvim>,
}

impl Reader {
    /// Start drawing `file` at `size`, columns by rows. `None` where nothing
    /// here can: the caller has its text. `beside` is the folder its pictures
    /// are looked for from, when that is not its own.
    pub fn open(file: PathBuf, beside: Option<PathBuf>, size: (u16, u16)) -> Option<Self> {
        // A test starts no program.
        if cfg!(test) || size.0 < 20 || size.1 < 3 {
            return None;
        }
        let mut reader = Self {
            file,
            beside,
            size,
            which: setup(),
            nvim: None,
        };
        reader.start().then_some(reader)
    }

    fn start(&mut self) -> bool {
        while let Some(argv) = argv(self.which, &self.file) {
            self.nvim = Nvim::start(&argv, self.beside.as_deref(), self.size);
            if self.nvim.is_some() {
                return true;
            }
            self.next();
        }
        false
    }

    fn next(&mut self) {
        give_up_on(self.which);
        self.which = setup();
    }

    /// Read what has arrived. False once there is nothing left to show it.
    pub fn alive(&mut self) -> bool {
        let Some(nvim) = &mut self.nvim else {
            return false;
        };
        nvim.pump();
        let late = match self.which {
            Setup::Ours => FETCHING,
            _ => PATIENCE,
        };
        match nvim.state {
            State::Ready(_) if nvim.stdout.is_some() => true,
            State::Starting if nvim.stdout.is_some() && nvim.since.elapsed() < late => true,
            // It worked and then went away: this README goes back to text, and
            // the next one tries again.
            State::Ready(_) => {
                self.nvim = None;
                false
            }
            State::Starting | State::Absent => {
                self.next();
                self.start()
            }
        }
    }

    /// Whether it has closed, without reading what it drew before that.
    pub fn gone(&self) -> bool {
        self.nvim.as_ref().is_none_or(|n| n.stdout.is_none())
    }

    /// Whether it has the README drawn.
    pub fn ready(&self) -> bool {
        self.nvim.as_ref().is_some_and(|n| match n.state {
            State::Ready(at) => !n.screen.pictures.is_empty() || at.elapsed() > PICTURES,
            _ => false,
        })
    }

    /// Bring `line`, from 1, to the top, and the shaded row to it. Only once it is `ready`:
    /// before that the plugin has yet to say how tall each line is.
    pub fn show(&mut self, line: usize) {
        if let Some(nvim) = &mut self.nvim {
            let id = nvim.lua(MOVE, vec![TO_LINE.into(), line.into()]);
            nvim.placing.push(id);
        }
    }

    /// Mark `spot` as the link `enter` opens, or nothing. `shown` is where it shows when the
    /// link is in a table.
    pub fn mark(&mut self, spot: Option<Spot>, shown: Option<Shown>) {
        if let Some(nvim) = &mut self.nvim {
            nvim.screen.shown = shown;
            nvim.screen.settle();
            let at = spot.map_or([0; 4], |s| [s.line, s.from, s.to_line, s.to]);
            nvim.lua(MARK, at.map(Value::from).to_vec());
        }
    }

    /// Whether the row is in a code block, which `yy` then copies: its box says so.
    pub fn copies(&mut self, on: bool) {
        if let Some(nvim) = self.nvim.as_mut().filter(|n| n.screen.copies != on) {
            nvim.screen.copies = on;
            nvim.screen.settle();
        }
    }

    /// Shade the row the keys are on, or stop: the pane has them, or is being left.
    pub fn shade(&mut self, on: bool) {
        if let Some(nvim) = &mut self.nvim {
            nvim.shade(on);
        }
    }

    pub fn shaded(&self) -> bool {
        self.nvim.as_ref().is_some_and(|n| n.shaded)
    }

    /// The row the keys are on. `None` until a command that moves it has answered.
    pub fn place(&self) -> Option<&At> {
        self.nvim.as_ref().and_then(|n| n.at.as_ref())
    }

    /// Whether the row is on its way somewhere, and `place` about to change.
    pub fn moving(&self) -> bool {
        let out = |n: &Nvim| n.moving.is_some() || !n.placing.is_empty();
        self.nvim.as_ref().is_some_and(out)
    }

    /// Wait until the row is where the keys so far have sent it. False when it is still on
    /// its way after `ARRIVING`: `place` is then about another row.
    pub fn arrived(&mut self) -> bool {
        let since = Instant::now();
        while self.moving() {
            let left = ARRIVING.saturating_sub(since.elapsed());
            let Some(nvim) = self.nvim.as_mut().filter(|_| !left.is_zero()) else {
                return false;
            };
            let Some(fd) = nvim.fd() else { return false };
            let mut poll = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one `pollfd` that outlives the call, on a descriptor this owns.
            unsafe { libc::poll(&mut poll, 1, left.as_millis() as libc::c_int + 1) };
            nvim.pump();
        }
        true
    }

    /// Do `act`, where there is something in view for it.
    pub fn act(&mut self, act: Act) {
        if let Some(nvim) = self.nvim.as_mut().filter(|n| n.offers.has(act)) {
            nvim.act(act as u64);
            if act == Act::Full {
                // Known before the answer is in, so that a move right after is not one in
                // the empty window the picture is in.
                nvim.offers.0 ^= Offers::FULL;
                nvim.screen.full = nvim.offers.full();
            }
        }
    }

    pub fn offers(&self) -> Offers {
        self.nvim.as_ref().map_or(Offers::default(), |n| n.offers)
    }

    /// Whether an answer to what is on offer is still to come.
    pub fn asking(&self) -> bool {
        self.nvim.as_ref().is_some_and(|n| n.asking.is_some())
    }

    pub fn resize(&mut self, size: (u16, u16)) {
        if size == self.size || size.0 < 20 || size.1 < 3 {
            return;
        }
        self.size = size;
        if let Some(nvim) = &mut self.nvim {
            nvim.screen.room = size.0.into();
            nvim.call("nvim_ui_try_resize", vec![size.0.into(), size.1.into()]);
        }
    }

    pub fn canvas(&mut self) -> Option<&mut dyn Canvas> {
        self.nvim.as_mut().map(|n| n as &mut dyn Canvas)
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        crate::runs::untemp(&self.file);
        crate::runs::untemp(&crate::runs::temp_path("init.lua"));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Starting,
    Ready(Instant),
    Absent,
}

/// A running Neovim and what it has drawn.
struct Nvim {
    /// `None` in a test, which starts no program.
    child: Option<Child>,
    stdin: ChildStdin,
    /// `None` once Neovim has closed it.
    stdout: Option<ChildStdout>,
    inbox: Vec<u8>,
    calls: u64,
    state: State,
    since: Instant,
    screen: Screen,
    /// Moves asked for, not yet sent, and the call being waited for. One at
    /// a time: a key held down would otherwise queue moves that go on long
    /// after it is let go.
    moves: Vec<(Action, u32)>,
    moving: Option<u64>,
    /// The other calls that will answer where the cursor is.
    placing: Vec<u64>,
    /// The row it is on.
    at: Option<At>,
    /// Whether that row is shaded: from the first key the pane takes.
    shaded: bool,
    /// The call that will answer the colors of it.
    shading: Option<u64>,
    /// What can be done to what is in view, the call that is asking, and whether something
    /// was drawn since it was made. One at a time, for a playing video draws all the time.
    offers: Offers,
    asking: Option<u64>,
    stale: bool,
}

impl Nvim {
    fn start(argv: &[String], beside: Option<&Path>, (cols, rows): (u16, u16)) -> Option<Self> {
        let mut argv = argv.to_vec();
        let at = argv.iter().position(|a| a == "nvim")?;
        argv.insert(at + 1, "--embed".into());
        let mut command = Command::new(&argv[0]);
        command.args(&argv[1..]);
        let mut child = command
            // Not where the user is standing: Neovim looks there for settings.
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // A ctrl-c meant for a program given the terminal is not for this.
            .process_group(0)
            .spawn()
            .ok()?;
        let (stdin, stdout) = (child.stdin.take()?, child.stdout.take()?);
        // SAFETY: a descriptor this owns, and a flag added to its own.
        unsafe {
            let fd = stdout.as_raw_fd();
            let flags = libc::fcntl(fd, libc::F_GETFL);
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
        let mut nvim = Self {
            child: Some(child),
            stdin,
            stdout: Some(stdout),
            inbox: Vec::new(),
            calls: 0,
            state: State::Starting,
            since: Instant::now(),
            screen: Screen::new(cols, rows, tui_core::term_info().cell),
            moves: Vec::new(),
            moving: None,
            placing: Vec::new(),
            at: None,
            shaded: false,
            shading: None,
            offers: Offers::default(),
            asking: None,
            stale: false,
        };
        let on = |name: &str| (Value::from(name), Value::from(true));
        nvim.call(
            "nvim_ui_attach",
            vec![
                cols.into(),
                rows.into(),
                Value::Map(vec![
                    on("rgb"),
                    on("ext_linegrid"),
                    on("stdout_tty"),
                    on("ext_termcolors"),
                ]),
            ],
        );
        let folder = beside.map_or(String::new(), |b| b.to_string_lossy().into_owned());
        nvim.lua(START, vec![folder.into(), crate::readme::READING.into()]);
        Some(nvim)
    }

    fn call(&mut self, method: &str, args: Vec<Value>) -> u64 {
        self.calls += 1;
        let message = Value::Array(vec![
            0.into(),
            self.calls.into(),
            method.into(),
            Value::Array(args),
        ]);
        let mut bytes = Vec::new();
        // Into memory, so it cannot fail; and a Neovim that is gone is found
        // out by the read.
        let _ = rmpv::encode::write_value(&mut bytes, &message);
        let _ = self.stdin.write_all(&bytes);
        self.calls
    }

    /// Run one of this file's own scripts. The only way anything is run in Neovim, and it
    /// takes no text that was not written here.
    fn lua(&mut self, script: &'static str, args: Vec<Value>) -> u64 {
        self.call("nvim_exec_lua", vec![script.into(), Value::Array(args)])
    }

    /// Shade the row the cursor is on or stop, and ask which it is if no command has said.
    fn shade(&mut self, on: bool) {
        // A picture on the whole pane is another window, with no row of the document.
        if self.offers.full() {
            return;
        }
        if std::mem::replace(&mut self.shaded, on) != on {
            let id = self.lua(SHADE, vec![u64::from(on).into()]);
            self.shading = on.then_some(id);
            if !on {
                self.screen.colors = None;
                self.screen.settle();
            }
        }
        if on && self.at.is_none() && self.moving.is_none() && self.placing.is_empty() {
            let id = self.lua(MOVE, vec![0.into(), 0.into()]);
            self.placing.push(id);
        }
    }

    /// Take in everything Neovim has written so far, without waiting.
    fn pump(&mut self) {
        let mut chunk = [0u8; 65536];
        while let Some(stdout) = &mut self.stdout {
            match stdout.read(&mut chunk) {
                Ok(0) => self.stdout = None,
                Ok(n) => self.inbox.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => self.stdout = None,
            }
        }
        let inbox = std::mem::take(&mut self.inbox);
        let mut rest = &inbox[..];
        while !rest.is_empty() {
            let mut next = rest;
            match rmpv::decode::read_value(&mut next) {
                Ok(message) => {
                    self.take(&message);
                    rest = next;
                }
                // The end of it has not arrived.
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                // Not msgpack: whatever this is, it is not a Neovim.
                Err(_) => {
                    self.stdout = None;
                    rest = &[];
                }
            }
        }
        self.inbox = rest.to_vec();
        self.answer();
        self.send_move();
        if self.stale && self.asking.is_none() && matches!(self.state, State::Ready(_)) {
            self.stale = false;
            self.asking = Some(self.act(0));
            // Neovim says where its cursor is whenever something moves it. A drawn row has
            // none, and a picture that arrives above it moves it as much.
            let drawn = self.shaded && matches!(self.at, Some(At::Drawn(_)));
            if drawn && self.moving.is_none() && self.placing.is_empty() {
                let id = self.lua(MOVE, vec![0.into(), 0.into()]);
                self.placing.push(id);
            }
        }
    }

    /// Run `ACT`: an `Act`, or 0 to only be told what is on offer.
    fn act(&mut self, act: u64) -> u64 {
        self.lua(ACT, vec![act.into()])
    }

    fn take(&mut self, message: &Value) {
        let Some(m) = message.as_array() else { return };
        let id = m.get(1).and_then(Value::as_u64);
        match m.first().and_then(Value::as_u64) {
            Some(1) if id == self.moving || self.placing.iter().any(|p| Some(*p) == id) => {
                if id == self.moving {
                    self.moving = None;
                }
                self.placing.retain(|p| Some(*p) != id);
                if let Some(at) = placed(m.get(3)) {
                    self.screen.drawn = match &at {
                        At::Drawn(drawn) => Some(drawn.row),
                        At::Text(_) => None,
                    };
                    self.at = Some(at);
                    self.screen.settle();
                }
            }
            Some(1) if id == self.asking => {
                self.asking = None;
                self.offers = Offers(m.get(3).and_then(Value::as_u64).unwrap_or(0));
                self.screen.full = self.offers.full();
                self.screen.settle();
            }
            Some(1) if id.is_some() && id == self.shading => {
                self.shading = None;
                let colors = m.get(3).and_then(Value::as_array);
                let color = |i: usize| colors.and_then(|c| c.get(i)?.as_i64());
                self.screen.colors = color(0).zip(color(1));
                self.screen.settle();
            }
            Some(2) if m.len() == 3 => {
                let args = m[2].as_array().map_or(&[][..], Vec::as_slice);
                match m[1].as_str() {
                    Some("redraw") => {
                        self.stale |= args.iter().any(draws);
                        args.iter().for_each(|batch| self.screen.redraw(batch));
                    }
                    Some("readme") if self.state == State::Starting => {
                        self.state = match args.first().and_then(Value::as_str) {
                            Some("ready") => State::Ready(Instant::now()),
                            _ => State::Absent,
                        };
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Answer what the plugin asked the terminal, as the terminal did when
    /// tui-core asked it. Asked again, its reply would arrive as keystrokes.
    fn answer(&mut self) {
        let info = tui_core::term_info();
        for ask in std::mem::take(&mut self.screen.asked) {
            let reply = match ask {
                Ask::Background if info.measured => {
                    let [r, g, b] = info.bg;
                    format!("\x1b]11;rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}")
                }
                Ask::Name => match &info.name {
                    Some(name) => format!("\x1bP>|{name}"),
                    None => continue,
                },
                Ask::Attributes if !info.attributes.is_empty() => {
                    let nums: Vec<String> = info.attributes.iter().map(u16::to_string).collect();
                    format!("\x1b[?{}c", nums.join(";"))
                }
                _ => continue,
            };
            self.call(
                "nvim_ui_term_event",
                vec!["termresponse".into(), reply.into()],
            );
        }
    }

    fn send_move(&mut self) {
        if self.moving.is_some() || self.moves.is_empty() {
            return;
        }
        let (action, times) = self.moves.remove(0);
        let which = match action {
            Action::Down => 1,
            Action::Up => 2,
            Action::PageDown => 3,
            Action::PageUp => 4,
            Action::Top => 5,
            Action::Bottom => 6,
            _ => return,
        };
        self.moving = Some(self.lua(MOVE, vec![which.into(), times.into()]));
    }
}

impl Drop for Nvim {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Canvas for Nvim {
    fn paint(&mut self, whole: bool) -> Vec<Paint> {
        self.pump();
        self.screen.paint(whole)
    }

    fn scroll(&mut self, action: Action) {
        // The document is under the picture, and stays where it was left.
        if self.offers.full() {
            return;
        }
        self.shade(true);
        match self.moves.last_mut() {
            Some((last, times)) if *last == action => *times += 1,
            _ => self.moves.push((action, 1)),
        }
        self.send_move();
    }

    fn place(&self) -> Option<(usize, usize)> {
        self.screen.place
    }

    fn fd(&self) -> Option<RawFd> {
        self.stdout.as_ref().map(AsRawFd::as_raw_fd)
    }
}

/// The row the keys are on, from the answer of `MOVE`. `None` for an answer without one, as
/// an error is: it is then the row it was.
fn placed(answer: Option<&Value>) -> Option<At> {
    let at = answer?.as_array()?;
    let n = |i: usize| at.get(i).and_then(Value::as_u64).map(|n| n as usize);
    let (line, from, to) = (n(0).filter(|line| *line > 0)?, n(1)?, n(2)?);
    let Some(rows) = at.get(4).and_then(Value::as_array) else {
        return Some(At::Text(Place { line, from, to }));
    };
    let says = |row: &Value| row.as_str().unwrap_or_default().to_string();
    let nth = n(3)?.checked_sub(1).filter(|nth| *nth < rows.len())?;
    Some(At::Drawn(Drawn {
        first: line,
        last: from,
        row: to,
        rows: rows.iter().map(says).collect(),
        nth,
    }))
}

/// Whether a batch of events changes what is on the screen. Not every one does, and asking
/// for `Offers` after one that came of asking would never end.
fn draws(batch: &Value) -> bool {
    let name = batch.as_array().and_then(|b| b.first());
    matches!(
        name.and_then(Value::as_str),
        Some("grid_line" | "grid_scroll" | "win_viewport" | "ui_send")
    )
}

/// What a plugin asks a terminal about itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    Background,
    Name,
    Attributes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Cell {
    /// Empty for the second half of a wide character.
    text: String,
    look: u64,
}

/// What a cell is part of, on the row the keys are on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Light {
    None,
    Row,
    Link,
}

/// A picture on the screen, in cells.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Picture {
    row: u16,
    col: u16,
    cols: u16,
    rows: u16,
    /// One sequence, or the several kitty cuts a large one into.
    parts: Vec<Vec<u8>>,
}

impl Picture {
    /// What draws it.
    fn paints(&self) -> impl Iterator<Item = Paint> + '_ {
        self.parts.iter().map(|part| Paint::Picture {
            row: self.row,
            col: self.col,
            bytes: part.clone(),
        })
    }

    /// Whether any of the cells `from..to` of `row` are under it.
    fn covers(&self, row: usize, from: usize, to: usize) -> bool {
        let (top, left) = (self.row as usize, self.col as usize);
        (top..top + self.rows as usize).contains(&row)
            && from < left + self.cols as usize
            && left < to
    }
}

/// Neovim's screen as it stands, and what has not been drawn of it yet.
struct Screen {
    cols: usize,
    rows: usize,
    /// The columns there is room for. Fewer than `cols` from when a narrower
    /// size is asked for until Neovim answers, and what is drawn in between has
    /// to fit: the cells past its new edge are never drawn over again.
    room: usize,
    cell: (u32, u32),
    cells: Vec<Cell>,
    looks: HashMap<u64, Value>,
    /// The default foreground and background, -1 for the terminal's own.
    base: (i64, i64),
    /// Runs of cells that changed: row, first column, one past the last.
    changed: Vec<(usize, usize, usize)>,
    /// What is on the screen now, so a cleared region can be drawn again
    /// without asking the plugin, which would not know it was needed.
    pictures: Vec<Picture>,
    queue: Vec<Paint>,
    asked: Vec<Ask>,
    /// Since when a frame has been half drawn.
    held: Option<Instant>,
    /// The end of a `ui_send` that stopped inside a sequence.
    tail: Vec<u8>,
    place: Option<(usize, usize)>,
    /// The window the document is in: the first one told of.
    window: Option<Value>,
    /// The row Neovim has its cursor on.
    cursor: usize,
    /// The colors of a shaded row and of a marked link, while the row is shaded. Neovim
    /// shades it, and marks the link, except behind what the plugin draws over the text: a
    /// table and wide code. There both are drawn here.
    colors: Option<(i64, i64)>,
    /// The marked link, when it is in a table.
    shown: Option<Shown>,
    /// The row the keys are on when it is a drawn one, and Neovim's cursor is elsewhere.
    drawn: Option<usize>,
    /// Whether a picture has the whole pane, and the row is under it.
    full: bool,
    /// The row that is lit now, and the cells of it that are the marked link.
    lit: Option<(usize, Range<usize>)>,
    /// Whether the row is in a code block.
    copies: bool,
    /// The cell `COPY` is drawn in now: its row and its column.
    icon: Option<(usize, usize)>,
}

impl Screen {
    fn new(cols: u16, rows: u16, cell: (u32, u32)) -> Self {
        let mut s = Self {
            cols: 0,
            rows: 0,
            room: cols.into(),
            cell,
            cells: Vec::new(),
            looks: HashMap::new(),
            base: (-1, -1),
            changed: Vec::new(),
            pictures: Vec::new(),
            queue: Vec::new(),
            asked: Vec::new(),
            held: None,
            tail: Vec::new(),
            place: None,
            window: None,
            cursor: 0,
            colors: None,
            shown: None,
            drawn: None,
            full: false,
            lit: None,
            copies: false,
            icon: None,
        };
        s.resize(cols as usize, rows as usize);
        s
    }

    fn resize(&mut self, cols: usize, rows: usize) {
        (self.cols, self.rows) = (cols, rows);
        self.clear();
    }

    fn clear(&mut self) {
        let blank = Cell {
            text: " ".into(),
            look: 0,
        };
        self.cells = vec![blank; self.cols * self.rows];
        self.all_changed();
    }

    fn all_changed(&mut self) {
        self.changed = (0..self.rows).map(|r| (r, 0, self.cols)).collect();
    }

    /// One batch of events: a name, then the arguments of each.
    fn redraw(&mut self, batch: &Value) {
        let Some((name, calls)) = batch.as_array().and_then(|b| b.split_first()) else {
            return;
        };
        let name = name.as_str().unwrap_or_default();
        for args in calls.iter().filter_map(Value::as_array) {
            let n = |i: usize| args.get(i).and_then(Value::as_i64).unwrap_or(0);
            let u = |i: usize| usize::try_from(n(i)).unwrap_or(0);
            match name {
                "grid_resize" => self.resize(u(1), u(2)),
                "grid_clear" => self.clear(),
                "grid_line" => {
                    if let Some(cells) = args.get(3).and_then(Value::as_array) {
                        self.line(u(1), u(2), cells);
                    }
                }
                "grid_scroll" => self.scroll((u(1), u(2)), (u(3), u(4)), n(5)),
                "hl_attr_define" => {
                    if let Some(look) = args.get(1) {
                        self.looks.insert(n(0) as u64, look.clone());
                    }
                }
                "default_colors_set" => {
                    self.base = (n(0), n(1));
                    self.all_changed();
                }
                // A picture on the whole pane is a window too, and it says it is at its end.
                "win_viewport" if self.is_documents(args.get(1)) => {
                    let (top, of) = (u(2), u(6));
                    self.place = (of > 0).then_some((top + 1, of));
                }
                "grid_cursor_goto" => self.cursor = u(1),
                "flush" => self.settle(),
                "ui_send" => {
                    if let Some(bytes) = args.first().and_then(|v| match v {
                        Value::String(s) => Some(s.as_bytes()),
                        v => v.as_slice(),
                    }) {
                        self.sent(bytes);
                    }
                }
                _ => {}
            }
        }
    }

    fn is_documents(&mut self, window: Option<&Value>) -> bool {
        if self.window.is_none() {
            self.window = window.cloned();
        }
        self.window.as_ref() == window
    }

    fn line(&mut self, row: usize, from: usize, cells: &[Value]) {
        let (mut col, mut look) = (from, 0);
        for cell in cells.iter().filter_map(Value::as_array) {
            let text = cell.first().and_then(Value::as_str).unwrap_or(" ");
            look = cell.get(1).and_then(Value::as_u64).unwrap_or(look);
            let times = cell.get(2).and_then(Value::as_u64).unwrap_or(1);
            for _ in 0..times {
                if row >= self.rows || col >= self.cols {
                    break;
                }
                self.cells[row * self.cols + col] = Cell {
                    text: text.into(),
                    look,
                };
                col += 1;
            }
        }
        if row < self.rows && col > from {
            self.changed.push((row, from, col));
        }
    }

    /// Copy the cells of a region up by `by` rows, or down when negative.
    fn scroll(&mut self, rows: (usize, usize), cols: (usize, usize), by: i64) {
        let (top, bottom) = (rows.0, rows.1.min(self.rows));
        let (left, right) = (cols.0, cols.1.min(self.cols));
        let far = by.unsigned_abs() as usize;
        if left >= right || top + far >= bottom {
            return;
        }
        let mut copy = |to: usize, from: usize| {
            for col in left..right {
                self.cells[to * self.cols + col] = self.cells[from * self.cols + col].clone();
            }
            self.changed.push((to, left, right));
        };
        if by > 0 {
            (top..bottom - far).for_each(|r| copy(r, r + far));
        } else {
            (top + far..bottom).rev().for_each(|r| copy(r, r - far));
        }
    }

    /// Light the row the keys are on now, and put out the one they were on. Not the cells
    /// under a picture: text there would take the picture off the screen.
    fn light(&mut self) {
        let row = self.drawn.unwrap_or(self.cursor);
        let on = self.colors.is_some() && !self.full && row < self.rows;
        let icon = self.corner(row).filter(|_| on && self.copies);
        if icon != self.icon {
            let was = std::mem::replace(&mut self.icon, icon);
            let cells = [was, icon].into_iter().flatten();
            let there = cells.filter(|(row, col)| *row < self.rows && col + 1 < self.cols);
            self.changed
                .extend(there.map(|(row, col)| (row, col - 1, col + 2)));
        }
        let now = on.then(|| (row, self.found(row)));
        if now == self.lit {
            return;
        }
        let was = std::mem::replace(&mut self.lit, now);
        let rows = [was, self.lit.clone()].into_iter().flatten();
        for row in rows.map(|(row, _)| row).filter(|row| *row < self.rows) {
            let bare = |col: &usize| !self.pictures.iter().any(|p| p.covers(row, *col, col + 1));
            let cells = (0..self.document()).filter(bare);
            self.changed.extend(cells.map(|col| (row, col, col + 1)));
        }
    }

    /// Where `COPY` goes on the box `row` is in: near the corner at its top right. `None`
    /// when that has scrolled away, or the language's name is where the icon would be. No
    /// line of the code ends in such a corner, since the side of the box comes after it.
    fn corner(&self, row: usize) -> Option<(usize, usize)> {
        (0..=row.min(self.rows.checked_sub(1)?))
            .rev()
            .find_map(|row| {
                let cells = &self.cells[row * self.cols..][..self.document()];
                let end = cells.iter().rposition(|c| !c.text.trim().is_empty())?;
                if cells[end].text != "╮" {
                    return None;
                }
                let from = end.checked_sub(COPY_FROM_CORNER + 1)?;
                let border = cells[from..end].iter().all(|c| c.text == "─");
                border.then_some((row, end - COPY_FROM_CORNER))
            })
    }

    /// How many columns the document has: an empty window has the rest (`START`).
    fn document(&self) -> usize {
        match self.cols > crate::readme::READING + 1 {
            true => crate::readme::READING,
            false => self.cols,
        }
    }

    /// The cells of `row` that are the marked link, or none.
    fn found(&self, row: usize) -> Range<usize> {
        let cells = &self.cells[row * self.cols..][..self.document()];
        let bytes = match &self.shown {
            None => 0..0,
            Some(Shown::Bytes(bytes)) => bytes.clone(),
            Some(Shown::Words(words)) => {
                let said: String = cells.iter().map(|c| &*c.text).collect();
                let at = said.match_indices(&words.text).nth(words.before);
                at.map_or(0..0, |(from, _)| from..from + words.text.len())
            }
        };
        if bytes.is_empty() {
            return 0..0;
        }
        // The cell that byte is in, as the cells before it are long.
        let cell = |byte: usize| {
            let mut end = 0;
            let ends = cells.iter().map(|c| {
                end += c.text.len();
                end
            });
            ends.take_while(|end| *end <= byte).count()
        };
        cell(bytes.start)..cell(bytes.end - 1) + 1
    }

    /// Turn the cells that changed into text to draw. It goes over whatever
    /// pictures were there, and they are gone, as they are on a terminal.
    fn settle(&mut self) {
        self.light();
        let mut runs = std::mem::take(&mut self.changed);
        runs.sort_unstable();
        // One run where several touch: a scrolled row is usually then written.
        let mut merged: Vec<(usize, usize, usize)> = Vec::new();
        for (row, from, to) in runs {
            match merged.last_mut() {
                Some(last) if last.0 == row && from <= last.2 => last.2 = last.2.max(to),
                _ => merged.push((row, from, to)),
            }
        }
        for (row, from, to) in &merged {
            self.pictures.retain(|p| !p.covers(*row, *from, *to));
        }
        for (row, from, to) in merged {
            let text = self.text(row, from, to);
            self.queue.push(text);
        }
    }

    fn text(&self, row: usize, from: usize, to: usize) -> Paint {
        let to = to.min(self.room).max(from);
        let mut text = String::new();
        let mut look = None;
        let lit = self.lit.as_ref().filter(|(on, _)| *on == row);
        for col in from..to {
            let cell = &self.cells[row * self.cols + col];
            let light = match lit {
                Some((_, link)) if link.contains(&col) => Light::Link,
                Some(_) if col < self.document() => Light::Row,
                _ => Light::None,
            };
            // In the color of the text: in the border's it was hard to see.
            let own = match self.icon == Some((row, col)) {
                true => 0,
                false => cell.look,
            };
            if look != Some((own, light)) {
                look = Some((own, light));
                text.push_str(&self.sgr(own, light));
            }
            text.push_str(match self.icon {
                Some((on, at)) if on == row && col == at => COPY,
                Some((on, at)) if on == row && col.abs_diff(at) == 1 => " ",
                _ => &cell.text,
            });
        }
        text.push_str("\x1b[0m");
        Paint::Text {
            row: row as u16,
            col: from as u16,
            text,
        }
    }

    fn sgr(&self, look: u64, light: Light) -> String {
        let look = self.looks.get(&look);
        let get = |name: &str| {
            look.and_then(Value::as_map)
                .and_then(|m| m.iter().find(|(k, _)| k.as_str() == Some(name)))
                .map(|(_, v)| v)
        };
        let is = |name: &str| get(name).and_then(Value::as_bool) == Some(true);
        let color = |name: &str, base: i64| get(name).and_then(Value::as_i64).unwrap_or(base);
        let mut s = String::from("\x1b[0");
        for (name, code) in [
            ("bold", "1"),
            ("dim", "2"),
            ("italic", "3"),
            ("underline", "4"),
            ("undercurl", "4"),
            ("reverse", "7"),
            ("strikethrough", "9"),
        ] {
            if is(name) || light == Light::Link && matches!(name, "bold" | "underline") {
                s.push(';');
                s.push_str(code);
            }
        }
        let own = get("background").and_then(Value::as_i64);
        let behind = match (light, self.colors) {
            (Light::Link, Some((_, link))) if link >= 0 => link,
            // A cell with a color of its own keeps it, as it does under 'cursorline'.
            (Light::Row, Some((row, _))) if row >= 0 => own.unwrap_or(row),
            _ => own.unwrap_or(self.base.1),
        };
        for (code, c) in [(38, color("foreground", self.base.0)), (48, behind)] {
            if c >= 0 {
                let (r, g, b) = (c >> 16 & 255, c >> 8 & 255, c & 255);
                s.push_str(&format!(";{code};2;{r};{g};{b}"));
            }
        }
        s.push('m');
        s
    }

    /// Read what a plugin sent to the terminal it thinks it has.
    fn sent(&mut self, bytes: &[u8]) {
        // The text it was drawn over goes first.
        self.settle();
        let mut all = std::mem::take(&mut self.tail);
        all.extend_from_slice(bytes);
        let mut rest = &all[..];
        let mut at = (0u16, 0u16);
        while let Some(start) = rest.iter().position(|b| *b == 0x1b) {
            rest = &rest[start..];
            let Some(len) = sequence(rest) else {
                // Kept for the next one, unless it is never going to end.
                if rest.len() < 1 << 24 {
                    self.tail = rest.to_vec();
                }
                return;
            };
            let (one, after) = rest.split_at(len);
            rest = after;
            match one {
                b"\x1b[c" => self.asked.push(Ask::Attributes),
                b"\x1b[>0q" | b"\x1b[>q" => self.asked.push(Ask::Name),
                b"\x1b]11;?\x07" | b"\x1b]11;?\x1b\\" => self.asked.push(Ask::Background),
                b"\x1b[?2026h" => self.held = Some(Instant::now()),
                b"\x1b[?2026l" => self.held = None,
                _ if one.starts_with(b"\x1b[") && one.ends_with(b"H") => {
                    let nums = String::from_utf8_lossy(&one[2..one.len() - 1]);
                    let mut nums = nums
                        .split(';')
                        .map(|n| n.parse::<u16>().unwrap_or(1).max(1) - 1);
                    at = (nums.next().unwrap_or(0), nums.next().unwrap_or(0));
                }
                _ if tui_core::canvas::is_picture(one) => self.picture(at, one),
                _ => {}
            }
        }
    }

    fn picture(&mut self, (row, col): (u16, u16), bytes: &[u8]) {
        self.queue.push(Paint::Picture {
            row,
            col,
            bytes: bytes.to_vec(),
        });
        let keys = kitty_keys(bytes);
        let key = |k: &str| keys.iter().find(|(name, _)| name == k).map(|(_, v)| &**v);
        if !keys.is_empty() {
            // The rest of one cut into several, which names no picture.
            if key("a").is_none() {
                if let Some(p) = self.pictures.last_mut() {
                    if p.parts.last().is_some_and(|part| more_follows(part)) {
                        p.parts.push(bytes.to_vec());
                    }
                }
                return;
            }
            // Deleted; or put on the screen by text that stands for it, and
            // so drawn again whenever the text is.
            if key("a") != Some("T") || key("U") == Some("1") {
                return;
            }
        }
        let (cols, rows) = covers(bytes, self.cell);
        let new = Picture {
            row,
            col,
            cols,
            rows,
            parts: vec![bytes.to_vec()],
        };
        self.pictures
            .retain(|p| (p.row, p.col, p.cols, p.rows) != (row, col, cols, rows));
        self.pictures.push(new);
    }

    fn paint(&mut self, whole: bool) -> Vec<Paint> {
        if whole {
            self.changed.clear();
            let pictures = std::mem::take(&mut self.pictures);
            // Not only pictures: kitty's may be ones text will stand for.
            let mut out: Vec<Paint> = (0..self.rows).map(|r| self.text(r, 0, self.cols)).collect();
            let sent = std::mem::take(&mut self.queue).into_iter().filter(
                |p| matches!(p, Paint::Picture { bytes, .. } if !kitty_keys(bytes).is_empty()),
            );
            out.splice(0..0, sent);
            out.extend(pictures.iter().flat_map(Picture::paints));
            self.pictures = pictures;
            return out;
        }
        if self.held.is_some_and(|since| since.elapsed() < HELD) {
            return Vec::new();
        }
        std::mem::take(&mut self.queue)
    }
}

/// The length of the escape sequence `bytes` starts with, or `None` when its
/// end is not there.
fn sequence(bytes: &[u8]) -> Option<usize> {
    match bytes.get(1)? {
        b'[' => bytes[2..]
            .iter()
            .position(|b| (0x40..0x7f).contains(b))
            .map(|n| n + 3),
        b']' | b'P' | b'_' | b'^' | b'X' => {
            let mut i = 2;
            while i < bytes.len() {
                match bytes[i] {
                    0x07 if bytes[1] == b']' => return Some(i + 1),
                    // Doubled, by tmux: part of what it carries.
                    0x1b if bytes.get(i + 1)? == &0x1b => i += 2,
                    0x1b => return Some(i + 2),
                    _ => i += 1,
                }
            }
            None
        }
        _ => Some(2),
    }
}

/// The `key=value`s at the head of a kitty sequence; none for another kind.
fn kitty_keys(bytes: &[u8]) -> Vec<(String, String)> {
    let Some(at) = bytes.windows(3).take(16).position(|w| w == b"\x1b_G") else {
        return Vec::new();
    };
    let head = bytes[at + 3..]
        .split(|b| *b == b';' || *b == 0x1b)
        .next()
        .unwrap_or_default();
    String::from_utf8_lossy(head)
        .split(',')
        .filter_map(|k| k.split_once('='))
        .map(|(k, v)| (k.into(), v.into()))
        .collect()
}

fn more_follows(bytes: &[u8]) -> bool {
    kitty_keys(bytes).contains(&("m".into(), "1".into()))
}

/// How many cells a picture covers, from the pixels it says it has. One when
/// it does not say: it is then forgotten only when its corner is drawn over.
fn covers(bytes: &[u8], cell: (u32, u32)) -> (u16, u16) {
    let head = &bytes[..bytes.len().min(256)];
    let head = String::from_utf8_lossy(head);
    let keys = kitty_keys(bytes);
    let key = |k: &str| {
        keys.iter()
            .find(|(name, _)| name == k)
            .and_then(|(_, v)| v.parse().ok())
    };
    let px = if !keys.is_empty() {
        key("s").zip(key("v"))
    } else {
        // Sixel's raster attributes: `"1;1;width;height`.
        head.split_once('"').and_then(|(_, r)| {
            let mut n = r
                .split(|c: char| !c.is_ascii_digit())
                .map(|n| n.parse::<u32>().ok());
            n.nth(2).flatten().zip(n.next().flatten())
        })
    };
    let (w, h) = px.unwrap_or((1, 1));
    let cells = |px: u32, cell: u32| px.div_ceil(cell.max(1)).clamp(1, 1000) as u16;
    (cells(w, cell.0), cells(h, cell.1))
}

/// A `Reader` with this in the place of its Neovim: it answers each move with the next of
/// `rows`, after `late`, and everything else with nothing. A test starts no program.
#[cfg(test)]
pub(crate) fn stand_in(rows: Vec<Place>, late: Duration) -> Reader {
    use std::os::{fd::OwnedFd, unix::net::UnixStream};
    let pair = || UnixStream::pair().expect("two ends");
    let ((stdin, mut asked), (stdout, mut answers)) = (pair(), pair());
    stdout.set_nonblocking(true).expect("a flag");
    std::thread::spawn(move || {
        let mut rows = rows.into_iter();
        while let Ok(call) = rmpv::decode::read_value(&mut asked) {
            let script = call[3][0].as_str().unwrap_or_default().to_string();
            let moved = script.starts_with(MOVE).then(|| rows.next()).flatten();
            let answer = moved.map_or(Value::Nil, |at| {
                std::thread::sleep(late);
                Value::Array([at.line, at.from, at.to].map(Value::from).to_vec())
            });
            let answer = Value::Array(vec![1.into(), call[1].clone(), Value::Nil, answer]);
            if rmpv::encode::write_value(&mut answers, &answer).is_err() {
                return;
            }
        }
    });
    let nvim = Nvim {
        child: None,
        stdin: OwnedFd::from(stdin).into(),
        stdout: Some(OwnedFd::from(stdout).into()),
        inbox: Vec::new(),
        calls: 0,
        state: State::Ready(Instant::now()),
        since: Instant::now(),
        screen: Screen::new(40, 5, (8, 16)),
        moves: Vec::new(),
        moving: None,
        placing: Vec::new(),
        at: None,
        shaded: false,
        shading: None,
        offers: Offers::default(),
        asking: None,
        stale: false,
    };
    Reader {
        file: PathBuf::new(),
        beside: None,
        size: (40, 5),
        which: Setup::Neither,
        nvim: Some(nvim),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIXEL: &[u8] = b"\x1bP0;1;0q\"1;1;40;44#0~-\x1b\\";

    /// Ten by five, in cells of 10 by 22 pixels, with its first blank drawn.
    fn screen() -> Screen {
        let mut s = Screen::new(10, 5, (10, 22));
        s.paint(true);
        s
    }

    fn event(name: &str, args: Vec<Value>) -> Value {
        Value::Array(vec![name.into(), Value::Array(args)])
    }

    fn line(s: &mut Screen, row: u64, col: u64, text: &str) {
        let cells = text
            .chars()
            .map(|c| Value::Array(vec![c.to_string().into(), 0.into()]))
            .collect();
        s.redraw(&event(
            "grid_line",
            vec![1.into(), row.into(), col.into(), Value::Array(cells)],
        ));
    }

    fn send(s: &mut Screen, bytes: &[u8]) {
        s.redraw(&event("ui_send", vec![Value::Binary(bytes.to_vec())]));
    }

    fn at(row: u16, col: u16, picture: &[u8]) -> Vec<u8> {
        let mut b = format!("\x1b7\x1b[{};{}H", row + 1, col + 1).into_bytes();
        b.extend_from_slice(picture);
        b.extend_from_slice(b"\x1b8");
        b
    }

    /// What was painted, as `row,col text` and `row,col picture`.
    fn said(paints: &[Paint]) -> Vec<String> {
        paints
            .iter()
            .map(|p| match p {
                Paint::Text { row, col, text } => {
                    format!("{row},{col} {}", crate::paint::unstyled(text))
                }
                Paint::Picture { row, col, .. } => format!("{row},{col} picture"),
            })
            .collect()
    }

    /// The pane gets narrower at once and Neovim a moment later. What was drawn
    /// in between left its last column on the screen, a row of `\u{2026}`.
    #[test]
    fn a_frame_from_before_a_resize_is_cut_to_the_new_size() {
        let mut s = screen();
        line(&mut s, 2, 0, "abcdefghij");
        s.room = 4;
        assert_eq!(said(&s.paint(true))[2], "2,0 abcd");
        line(&mut s, 3, 2, "klmnop");
        s.redraw(&event("flush", vec![]));
        assert_eq!(said(&s.paint(false)).last().unwrap(), "3,2 kl");
    }

    /// Only the cells that changed: a whole row would go over the picture
    /// beside them.
    #[test]
    fn only_what_changed_is_drawn() {
        let mut s = screen();
        line(&mut s, 2, 3, "abc");
        s.redraw(&event("flush", vec![]));
        assert_eq!(said(&s.paint(false)), ["2,3 abc"]);
        assert!(s.paint(false).is_empty());
        let region = [1, 0, 5, 0, 10, 1, 0].map(Value::from).to_vec();
        s.redraw(&event("grid_scroll", region));
        s.redraw(&event("flush", vec![]));
        assert!(said(&s.paint(false)).contains(&"1,0    abc    ".to_string()));
    }

    /// The region can be blanked at any time, and the plugin is not asked to
    /// send its pictures again: they are kept, until something is drawn there.
    #[test]
    fn a_picture_is_kept_until_it_is_drawn_over() {
        let mut s = screen();
        line(&mut s, 0, 0, "title");
        send(&mut s, &at(1, 2, SIXEL));
        assert_eq!(said(&s.paint(false)), ["0,0 title", "1,2 picture"]);
        let whole = said(&s.paint(true));
        assert_eq!(whole.len(), 6);
        assert_eq!(whole[5], "1,2 picture", "after the text it is over");
        // Four cells by two, so row 2 column 5 is its last and 6 is past it.
        line(&mut s, 2, 6, "x");
        s.redraw(&event("flush", vec![]));
        assert_eq!(s.pictures.len(), 1);
        line(&mut s, 2, 5, "x");
        s.redraw(&event("flush", vec![]));
        assert!(s.pictures.is_empty());
        assert!(!said(&s.paint(true)).iter().any(|p| p.contains("picture")));
    }

    /// The plugin's questions are ours to answer, and nothing it sends but a
    /// picture goes any further.
    #[test]
    fn questions_are_kept_and_the_rest_is_dropped() {
        let mut s = screen();
        send(
            &mut s,
            b"\x1b]11;?\x07\x1b[>0q\x1b[c\x1b]52;c;aGk=\x07\x1b]9;4;3\x1b\\\x1b[2Jtext",
        );
        assert_eq!(s.asked, [Ask::Background, Ask::Name, Ask::Attributes]);
        assert!(s.paint(false).is_empty());
    }

    #[test]
    fn a_sequence_cut_in_two_is_still_one() {
        let mut s = screen();
        let all = at(1, 0, SIXEL);
        // The place is in the same send as the picture's start.
        let (first, second) = all.split_at(all.len() - 8);
        send(&mut s, first);
        assert!(s.paint(false).is_empty());
        send(&mut s, second);
        assert_eq!(s.paint(false).len(), 1);
    }

    /// Half a frame is the text with its pictures gone.
    #[test]
    fn a_frame_is_held_until_it_is_whole() {
        let mut s = screen();
        send(&mut s, b"\x1b[?2026h");
        line(&mut s, 0, 0, "x");
        s.redraw(&event("flush", vec![]));
        assert!(s.paint(false).is_empty());
        send(&mut s, b"\x1b[?2026l");
        assert_eq!(said(&s.paint(false)), ["0,0 x"]);
    }

    /// kitty's are put on the screen by text that stands for them, which is
    /// drawn again like any other; sending the pixels again would not help.
    #[test]
    fn a_picture_text_stands_for_is_not_drawn_again() {
        let mut s = screen();
        send(
            &mut s,
            b"\x1b_Ga=T,U=1,f=32,s=1,v=1,t=d,q=2,i=5,c=1,r=1,m=1;AAAA\x1b\\\x1b_Gq=2,m=0;AAAA\x1b\\",
        );
        assert!(s.pictures.is_empty());
        // Sent once all the same, even when the first draw is a whole one.
        let whole = s.paint(true);
        let sent = |p: &&Paint| matches!(p, Paint::Picture { .. });
        assert_eq!(whole.iter().filter(sent).count(), 2);
        assert_eq!(s.paint(true).iter().filter(sent).count(), 0);
    }

    #[test]
    fn where_it_is_scrolled_to_is_one_based() {
        let mut s = screen();
        let view = |top: i64, bottom: i64| {
            let v = [2, 1000, top, bottom, top, 0, 28, 0].map(Value::from);
            event("win_viewport", v.to_vec())
        };
        s.redraw(&view(0, 12));
        assert_eq!(s.place, Some((1, 28)));
        s.redraw(&view(20, 28));
        assert_eq!(s.place, Some((21, 28)));
    }

    /// The window a picture is shown in has lines of its own.
    #[test]
    fn only_the_documents_window_says_where_it_is() {
        let mut s = screen();
        let view = |win: i64, of: i64| {
            let v = [2, win, 0, 5, 0, 0, of, 0].map(Value::from);
            event("win_viewport", v.to_vec())
        };
        s.redraw(&view(1000, 28));
        s.redraw(&view(1001, 5));
        assert_eq!(s.place, Some((1, 28)));
    }

    #[test]
    fn what_is_on_offer_is_read_from_its_bits() {
        let has =
            |bits| [Act::Play, Act::Full, Act::Left, Act::Right].map(|act| Offers(bits).has(act));
        assert_eq!(has(0), [false; 4]);
        assert_eq!(has(Offers::PLAY), [true, false, false, false]);
        assert_eq!(has(Offers::PICTURE), [false, true, false, false]);
        assert_eq!(has(Offers::WIDE), [false, false, true, true]);
        // From a picture on the whole pane there is always a way back.
        assert_eq!(has(Offers::FULL), [false, true, false, false]);
    }

    /// A README is a stranger's, and a key that reached Neovim could open its command line.
    /// So this holds everything the file sends to a list: no call that types, and no Lua
    /// but the scripts written here, which take numbers.
    #[test]
    fn no_key_is_ever_forwarded() {
        let source = include_str!("nvim.rs");
        let code = source.split("#[cfg(test)]\nmod tests").next().unwrap();
        let calls: std::collections::BTreeSet<&str> = code
            .split("call(")
            .skip(1)
            .filter_map(|rest| rest.trim_start().strip_prefix('"')?.split('"').next())
            .collect();
        let allowed = [
            "nvim_exec_lua",
            "nvim_ui_attach",
            "nvim_ui_term_event",
            "nvim_ui_try_resize",
        ];
        assert_eq!(calls.into_iter().collect::<Vec<_>>(), allowed);
        for typed in [
            "nvim_input",
            "feedkeys",
            "nvim_paste",
            "nvim_put",
            "nvim_command",
        ] {
            assert!(!code.contains(typed), "{typed}");
        }
        // Lua is run in one place, which takes a script of this file's and nothing made up
        // as the program runs.
        assert_eq!(code.matches("\"nvim_exec_lua\"").count(), 1);
        assert!(code.contains("fn lua(&mut self, script: &'static str, args: Vec<Value>)"));
    }

    /// Every command that moves the cursor says where it went, and an error says nothing.
    #[test]
    fn where_the_cursor_is_comes_back_with_the_move() {
        let there = Value::Array(vec![12.into(), 90.into(), 171.into()]);
        let (line, from, to) = (12, 90, 171);
        let text = At::Text(Place { line, from, to });
        assert_eq!(placed(Some(&there)), Some(text));
        let rows = Value::Array(vec!["one".into(), "two".into()]);
        let drawn = |nth: u64| {
            let mut at = [27, 35, 4, nth].map(Value::from).to_vec();
            at.push(rows.clone());
            Value::Array(at)
        };
        let Some(At::Drawn(at)) = placed(Some(&drawn(2))) else {
            panic!("no drawn row");
        };
        assert_eq!((at.first, at.last, at.row, at.nth), (27, 35, 4, 1));
        assert_eq!(at.rows, ["one", "two"]);
        assert_eq!(placed(Some(&drawn(3))), None);
        for none in [
            Value::Nil,
            Value::Array(vec![]),
            Value::Array(vec![0.into(), 0.into(), 0.into()]),
            Value::Array(vec![1.into(), 0.into()]),
        ] {
            assert_eq!(placed(Some(&none)), None);
        }
        assert_eq!(placed(None), None);
    }

    /// The row the keys are on, with what is drawn over the text on it as the plugin does:
    /// in cells that have no color of their own behind them.
    fn lit(text: &str, shown: Option<Shown>) -> Screen {
        let mut s = screen();
        line(&mut s, 1, 0, text);
        s.colors = Some((0x11_22_33, 0x44_55_66));
        s.shown = shown;
        s.redraw(&event(
            "grid_cursor_goto",
            [1, 1, 0].map(Value::from).to_vec(),
        ));
        s.redraw(&event("flush", vec![]));
        s
    }

    const ROW: &str = "\x1b[0;48;2;17;34;51m";
    const LINK: &str = "\x1b[0;1;4;48;2;68;85;102m";

    fn raw(paints: &[Paint], on: u16) -> Vec<String> {
        let text = |p: &Paint| match p {
            Paint::Text { row, text, .. } if *row == on => Some(text.clone()),
            _ => None,
        };
        paints.iter().filter_map(text).collect()
    }

    /// A table and wide code are drawn over the shade, so it is drawn over them, and gone
    /// when the keys are on another row or a picture has the pane.
    #[test]
    fn the_row_is_shaded_over_what_is_drawn_on_it() {
        let mut s = lit("abcdefghij", None);
        let first = raw(&s.paint(false), 1);
        assert_eq!(first, [format!("{ROW}abcdefghij\x1b[0m")]);
        let next = |s: &mut Screen, row: u64| {
            s.redraw(&event(
                "grid_cursor_goto",
                vec![1.into(), row.into(), 0.into()],
            ));
            s.redraw(&event("flush", vec![]));
            s.paint(false)
        };
        let paints = next(&mut s, 0);
        assert_eq!(raw(&paints, 1), ["\x1b[0mabcdefghij\x1b[0m"]);
        assert!(raw(&paints, 0)[0].starts_with(ROW));
        // A drawn row is shaded wherever Neovim has its cursor meanwhile.
        s.drawn = Some(1);
        let paints = next(&mut s, 2);
        assert_eq!(raw(&paints, 1), [format!("{ROW}abcdefghij\x1b[0m")]);
        assert!(raw(&paints, 2).is_empty());
        s.full = true;
        assert!(raw(&next(&mut s, 0), 1)[0].starts_with("\x1b[0m"));
    }

    /// The marked link of a table is found by what it says, and the same words before it
    /// are not it. A wide character is two cells of the row.
    #[test]
    fn a_link_in_a_table_is_marked_by_its_words() {
        let words = |text: &str, before| {
            let text = text.into();
            Some(Shown::Words(Words { text, before }))
        };
        let drawn = |s: &mut Screen| raw(&s.paint(false), 1).concat();
        let mut s = lit("ab cd ab x", words("ab", 1));
        let want = format!("{ROW}ab cd {LINK}ab{ROW} x\x1b[0m");
        assert_eq!(drawn(&mut s), want);
        // Not on this row, as when the plugin wrapped the cell: the row is shaded still.
        let mut s = lit("ab cd ab x", words("ab", 2));
        assert_eq!(drawn(&mut s), format!("{ROW}ab cd ab x\x1b[0m"));
        let mut s = lit("é cd ef xy", words("cd", 0));
        let want = format!("{ROW}é {LINK}cd{ROW} ef xy\x1b[0m");
        assert_eq!(drawn(&mut s), want);
        // On a drawn row it is known where: the é is two bytes.
        let mut s = lit("é cd ef xy", Some(Shown::Bytes(3..5)));
        assert_eq!(drawn(&mut s), want);
    }

    /// The box of the code block the row is in has the icon of what `yy` does, and no other
    /// box has: not from the row under it, nor where the name of the language is in the way.
    #[test]
    fn the_box_of_the_row_says_it_can_be_copied() {
        let mut s = Screen::new(12, 5, (10, 22));
        for (row, text) in ["╭─ sh ─────╮", "│ a ─────╮ │", "╰──────────╯", "text"]
            .iter()
            .enumerate()
        {
            line(&mut s, row as u64, 0, text);
        }
        s.colors = Some((0x11_22_33, 0x44_55_66));
        s.paint(true);
        let mut on = |row: u64, copies: bool| {
            s.copies = copies;
            let to = [1, row, 0].map(Value::from).to_vec();
            s.redraw(&event("grid_cursor_goto", to));
            s.redraw(&event("flush", vec![]));
            let top = raw(&s.paint(false), 0).concat();
            crate::paint::unstyled(&top)
        };
        assert_eq!(on(1, true), format!(" {COPY} "));
        assert_eq!(on(2, true), "", "it is there already");
        assert_eq!(on(3, false), "───", "the border is back");
        assert_eq!(on(1, true), format!(" {COPY} "));
        // Drawn again by Neovim, it still has it.
        line(&mut s, 0, 0, "╭─ sh ─────╮");
        s.redraw(&event("flush", vec![]));
        let whole = crate::paint::unstyled(&raw(&s.paint(false), 0).concat());
        assert_eq!(whole, format!("╭─ sh ── {COPY} ╮"));
        line(&mut s, 0, 0, "╭─ python ─╮");
        s.redraw(&event("flush", vec![]));
        assert_eq!(s.icon, None);
    }

    /// Text drawn where a picture is takes it off the screen, so the shade goes round it.
    #[test]
    fn the_shade_goes_round_a_picture() {
        let mut s = lit("abcdefghij", None);
        s.paint(false);
        s.colors = None;
        s.settle();
        s.paint(false);
        s.pictures.push(Picture {
            row: 1,
            col: 0,
            cols: 4,
            rows: 1,
            parts: Vec::new(),
        });
        s.colors = Some((0x11_22_33, 0x44_55_66));
        s.settle();
        assert_eq!(raw(&s.paint(false), 1), [format!("{ROW}efghij\x1b[0m")]);
        assert_eq!(s.pictures.len(), 1);
    }

    /// A README is a stranger's. However it is opened, it cannot be written,
    /// and what it says about how it should be opened is not read.
    #[test]
    fn it_is_opened_read_only_and_not_listened_to() {
        let file = Path::new("/x/README.md");
        for which in [Setup::Theirs, Setup::Ours] {
            let argv = argv(which, file).expect("a command");
            assert!(argv.iter().any(|a| a == "-R"), "{argv:?}");
            assert!(argv.iter().any(|a| a == "set nomodeline"), "{argv:?}");
            assert_eq!(argv.last().map(String::as_str), file.to_str());
        }
        assert_eq!(argv(Setup::Neither, file), None);
        crate::runs::untemp(&crate::runs::temp_path("init.lua"));
    }
}
