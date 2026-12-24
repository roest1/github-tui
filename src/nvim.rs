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
//! cursor (`MOVE`), "put it here" (`SHOW`), "mark this" (`MARK`) and four things done to a
//! picture or a wide block (`Act`). They take numbers and no text, so nothing typed at the
//! pane can reach Neovim's command line or change the file.
//!
//! ## The cursor
//!
//! Neovim has one, and says where on its screen it is (`grid_cursor_goto`). It is drawn
//! here as one reversed cell, once the pane has taken a key. Every command that moves it
//! answers where in the file it is now, as a line and a byte, and that is all this reads
//! back: which link is there, and where it leads, is worked out from the text this program
//! has (`doc::Map`), never asked of Neovim.

use std::collections::HashMap;
use std::io::{Read, Write};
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
local folder = ...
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
  vim.opt.fillchars:append { eob = ' ' }
  local ok = pcall(vim.cmd, 'ScaledMarkdown enable')
  say(ok and 'ready' or 'absent')
end
if vim.v.vim_did_enter == 1 then
  vim.schedule(start)
else
  vim.api.nvim_create_autocmd('VimEnter', { once = true, callback = vim.schedule_wrap(start) })
end
"#;

/// Where the cursor is, for the end of a command that may have moved it.
const WHERE: &str = "local at = vim.api.nvim_win_get_cursor(0) return { at[1], at[2] }";

/// Move the cursor, and answer where it is: its line, from 1, and the byte of that line.
///
/// Which motion is a number and so is how many: 1 and 2 are a row of the screen down and
/// up, 3 and 4 half a page, 5 the first line and 6 the last. Any other moves nothing, which
/// is how the place is asked for. A row of the screen and not a line of the file: a
/// paragraph is often one line, and the links in it could not be reached.
const MOVE: &str = r#"
local which, times = ...
local keys = ({ 'gj', 'gk', '\4', '\21', 'gg', 'G' })[which]
-- Where the settings show the source of the cursor's line, every line passed would turn
-- into its brackets and back.
vim.wo.concealcursor = 'nvic'
if keys then
  if which <= 2 then keys = math.max(1, times) .. keys end
  pcall(vim.cmd.normal, { keys, bang = true })
end
"#;

/// Put the cursor on a byte of a line, and answer where it is.
///
/// A line already in view moves nothing. One that is not goes to the middle, or to the
/// top when `top` is 1, as a heading does in a browser.
const SHOW: &str = r#"
local line, col, top = ...
-- A picture on the whole pane is a window over the document.
if vim.api.nvim_win_get_config(0).relative ~= '' then
  require('scaled_markdown.core.image.picture_fullscreen').close()
  vim.o.cmdheight = 0
end
line = math.min(line, vim.api.nvim_buf_line_count(0))
local seen = line >= vim.fn.line 'w0' and line <= vim.fn.line 'w$'
vim.wo.concealcursor = 'nvic'
vim.api.nvim_win_set_cursor(0, { line, col })
if top == 1 then
  vim.cmd 'normal! zt'
elseif not seen then
  vim.cmd 'normal! zz'
end
"#;

/// Mark the bytes from one place to another as the link the cursor is on, or mark nothing
/// when the first line is 0. What the plugin draws over the text, such as a table, covers
/// the mark.
const MARK: &str = r#"
local line, from, to_line, to = ...
local marks = vim.api.nvim_create_namespace 'github-tui'
vim.api.nvim_buf_clear_namespace(0, marks, 0, -1)
if line > 0 then
  vim.api.nvim_buf_set_extmark(0, marks, line - 1, from, {
    end_row = to_line - 1, end_col = to, hl_group = 'Visual', priority = 10000, strict = false,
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
/// `to_line`. Lines are counted from 1. None of it, when the two ends are alike, is a
/// heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spot {
    pub line: usize,
    pub from: usize,
    pub to_line: usize,
    pub to: usize,
}

impl Spot {
    /// The heading on `line`.
    pub fn heading(line: usize) -> Self {
        Self {
            line,
            from: 0,
            to_line: line,
            to: 0,
        }
    }

    fn is_heading(self) -> bool {
        (self.line, self.from) == (self.to_line, self.to)
    }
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

    /// Put the cursor where `spot` starts, and bring that into view. Only once it is
    /// `ready`: before that the plugin has yet to say how tall each line is.
    pub fn show(&mut self, spot: Spot) {
        if let Some(nvim) = &mut self.nvim {
            let top = usize::from(spot.is_heading());
            let id = nvim.lua(SHOW, [spot.line, spot.from, top].map(Value::from).to_vec());
            nvim.placing.push(id);
        }
    }

    /// Mark `spot` as the link the cursor is on, or nothing.
    pub fn mark(&mut self, spot: Option<Spot>) {
        if let Some(nvim) = &mut self.nvim {
            let at = spot.map_or([0; 4], |s| [s.line, s.from, s.to_line, s.to]);
            nvim.lua(MARK, at.map(Value::from).to_vec());
        }
    }

    /// Show the cursor from here on: the pane has the keys.
    pub fn point(&mut self) {
        if let Some(nvim) = &mut self.nvim {
            nvim.point();
        }
    }

    /// Where the cursor is in the file, as its line, from 1, and the byte of that line.
    /// `None` until a command that moves it has answered.
    pub fn cursor(&self) -> Option<(usize, usize)> {
        self.nvim.as_ref().and_then(|n| n.cursor)
    }

    /// The first line in view, from 1.
    pub fn top(&self) -> Option<usize> {
        let place = self.nvim.as_ref().and_then(|n| n.screen.place);
        place.map(|(top, _)| top)
    }

    /// Whether the cursor is on its way somewhere, and `cursor` about to change.
    pub fn moving(&self) -> bool {
        let out = |n: &Nvim| n.moving.is_some() || !n.placing.is_empty();
        self.nvim.as_ref().is_some_and(out)
    }

    /// Do `act`, where there is something in view for it.
    pub fn act(&mut self, act: Act) {
        if let Some(nvim) = self.nvim.as_mut().filter(|n| n.offers.has(act)) {
            nvim.act(act as u64);
            if act == Act::Full {
                // Known before the answer is in, so that a move right after is not one in
                // the empty window the picture is in.
                nvim.offers.0 ^= Offers::FULL;
                nvim.point_or_not();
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
    child: Child,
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
    /// Where it is in the file: its line, from 1, and the byte of that line.
    cursor: Option<(usize, usize)>,
    /// Whether it is shown: from the first key the pane takes.
    pointing: bool,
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
            child,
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
            cursor: None,
            pointing: false,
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
        nvim.lua(START, vec![folder.into()]);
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
        // The four that move the cursor end by saying where it is.
        let script = match script {
            MOVE | SHOW => format!("{script}{WHERE}"),
            other => other.to_string(),
        };
        self.call("nvim_exec_lua", vec![script.into(), Value::Array(args)])
    }

    /// Show the cursor, and ask where it is if no command has said yet.
    fn point(&mut self) {
        self.pointing = true;
        self.point_or_not();
        if self.cursor.is_none() && self.moving.is_none() && self.placing.is_empty() {
            let id = self.lua(MOVE, vec![0.into(), 0.into()]);
            self.placing.push(id);
        }
    }

    /// A picture on the whole pane is another window, and the cursor in it is not the
    /// document's.
    fn point_or_not(&mut self) {
        self.screen.pointing = self.pointing && !self.offers.full();
        self.screen.point();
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
                self.cursor = placed(m.get(3)).or(self.cursor);
            }
            Some(1) if id == self.asking => {
                self.asking = None;
                self.offers = Offers(m.get(3).and_then(Value::as_u64).unwrap_or(0));
                self.point_or_not();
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
        let _ = self.child.kill();
        let _ = self.child.wait();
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
        self.point();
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

/// Where the cursor is, from the answer of a command that says: a line, from 1, and a
/// byte of it. `None` for an answer without one, as an error is: the cursor is then where
/// it was.
fn placed(answer: Option<&Value>) -> Option<(usize, usize)> {
    let at = answer?.as_array()?;
    let n = |i: usize| at.get(i).and_then(Value::as_u64).map(|n| n as usize);
    n(0).filter(|line| *line > 0).zip(n(1))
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

/// The character kitty has stand for a cell of a picture.
const PLACEHOLDER: char = '\u{10EEEE}';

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
    /// Where Neovim has its cursor, as a row and a column of the screen.
    cursor: (usize, usize),
    /// Whether it is to be shown.
    pointing: bool,
    /// The cell it is drawn on, when it is.
    pointed: Option<(usize, usize)>,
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
            cursor: (0, 0),
            pointing: false,
            pointed: None,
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
                "grid_cursor_goto" => self.cursor = (u(1), u(2)),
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

    /// Turn the cells that changed into text to draw. It goes over whatever
    /// pictures were there, and they are gone, as they are on a terminal.
    fn settle(&mut self) {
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
        // Before the text, which is drawn with the cursor where it is now.
        self.point();
        for (row, from, to) in merged {
            let text = self.text(row, from, to);
            self.queue.push(text);
        }
    }

    /// Draw the cursor where it is now, and what was under it where it was.
    ///
    /// Over a picture too: a document often starts with a heading, which is one, and a pane
    /// just come into would show no cursor at all. The cell is then a hole in the picture,
    /// so when the cursor leaves, the picture is drawn again from what is kept of it.
    fn point(&mut self) {
        let (row, col) = self.cursor;
        let on = self.pointing && row < self.rows && col < self.cols;
        let now = on.then_some(self.cursor);
        let was = std::mem::replace(&mut self.pointed, now);
        if was == now {
            return;
        }
        if let Some(was) = was {
            self.cell(was);
            let under = self
                .pictures
                .iter()
                .filter(|p| p.covers(was.0, was.1, was.1 + 1));
            let again: Vec<Paint> = under.flat_map(Picture::paints).collect();
            self.queue.extend(again);
        }
        if let Some(now) = now {
            self.cell(now);
        }
    }

    /// Draw the one cell at `at` again, or the two a wide character has.
    fn cell(&mut self, (row, col): (usize, usize)) {
        if row >= self.rows || col >= self.cols {
            return;
        }
        let next = self.cells.get(row * self.cols + col + 1);
        let wide = col + 1 < self.cols && next.is_some_and(|c| c.text.is_empty());
        let text = self.text(row, col, col + 1 + usize::from(wide));
        self.queue.push(text);
    }

    fn text(&self, row: usize, from: usize, to: usize) -> Paint {
        let to = to.min(self.room).max(from);
        let mut text = String::new();
        let mut look = None;
        for (col, cell) in (from..to).zip(&self.cells[row * self.cols + from..]) {
            if self.pointed == Some((row, col)) {
                // A cell that stands for part of a picture names the picture by its
                // color, and reversed it would be a block of that.
                let part = cell.text.starts_with(PLACEHOLDER);
                let (under, shown) = match part {
                    true => ("\x1b[0m".to_string(), " "),
                    false => (self.sgr(cell.look), &*cell.text),
                };
                text.push_str(&format!("{under}\x1b[7m{shown}"));
                look = None;
                continue;
            }
            if look != Some(cell.look) {
                look = Some(cell.look);
                text.push_str(&self.sgr(cell.look));
            }
            text.push_str(&cell.text);
        }
        text.push_str("\x1b[0m");
        Paint::Text {
            row: row as u16,
            col: from as u16,
            text,
        }
    }

    fn sgr(&self, look: u64) -> String {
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
            if is(name) {
                s.push(';');
                s.push_str(code);
            }
        }
        for (code, c) in [
            (38, color("foreground", self.base.0)),
            (48, color("background", self.base.1)),
        ] {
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
        // It is over the cursor now, which the next frame draws again.
        if self.pointed.is_some_and(|(r, c)| new.covers(r, c, c + 1)) {
            self.pointed = None;
        }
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
            // The cursor again, where a picture has just gone over it.
            if let Some((row, col)) = self.pointed {
                if self.pictures.iter().any(|p| p.covers(row, col, col + 1)) {
                    out.push(self.text(row, col, col + 1));
                }
            }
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

    /// Ten cells of text and the cursor on the third.
    fn pointed() -> Screen {
        let mut s = screen();
        line(&mut s, 1, 0, "abcdefghij");
        s.pointing = true;
        s.redraw(&event(
            "grid_cursor_goto",
            [1, 1, 2].map(Value::from).to_vec(),
        ));
        s.redraw(&event("flush", vec![]));
        s
    }

    fn drawn(paints: &[Paint]) -> Vec<String> {
        let raw = |p: &Paint| match p {
            Paint::Text { row, col, text } => format!("{row},{col} {}", text.replace('\x1b', "^")),
            Paint::Picture { row, col, .. } => format!("{row},{col} picture"),
        };
        paints.iter().map(raw).collect()
    }

    /// The cursor is one reversed cell, and moving it puts back what was under it.
    #[test]
    fn the_cursor_is_a_reversed_cell() {
        let mut s = pointed();
        let first = drawn(&s.paint(false));
        assert_eq!(first.last().unwrap(), "1,0 ^[0mab^[0m^[7mc^[0mdefghij^[0m");
        assert!(drawn(&s.paint(true))[1].contains("b^[0m^[7mc^[0md"));
        s.redraw(&event(
            "grid_cursor_goto",
            [1, 1, 5].map(Value::from).to_vec(),
        ));
        s.redraw(&event("flush", vec![]));
        assert_eq!(
            drawn(&s.paint(false)),
            ["1,2 ^[0mc^[0m", "1,5 ^[0m^[7mf^[0m"]
        );
        // Not shown, it is not drawn: a pane nobody has the keys in.
        s.pointing = false;
        s.point();
        assert_eq!(drawn(&s.paint(false)), ["1,5 ^[0mf^[0m"]);
    }

    /// A sixel is sent once, so the hole the cursor made in it is closed from what is kept.
    #[test]
    fn a_picture_the_cursor_was_on_is_drawn_again() {
        let mut s = pointed();
        s.paint(false);
        // Four cells by two, from row 1 column 2: over the cursor.
        send(&mut s, &at(1, 2, SIXEL));
        s.redraw(&event("flush", vec![]));
        assert_eq!(drawn(&s.paint(false)), ["1,2 picture", "1,2 ^[0m^[7mc^[0m"]);
        // All of it drawn again, as after a clear: the cursor is still on top.
        assert_eq!(drawn(&s.paint(true)).last().unwrap(), "1,2 ^[0m^[7mc^[0m");
        s.redraw(&event(
            "grid_cursor_goto",
            [1, 3, 0].map(Value::from).to_vec(),
        ));
        s.redraw(&event("flush", vec![]));
        let left = ["1,2 ^[0mc^[0m", "1,2 picture", "3,0 ^[0m^[7m ^[0m"];
        assert_eq!(drawn(&s.paint(false)), left);
        assert_eq!(s.pictures.len(), 1);
    }

    /// kitty's picture is text that stands for it: a hole in it closes when the text is
    /// drawn again, and reversed it would be a block in the color that names the picture.
    #[test]
    fn the_cursor_on_a_picture_text_stands_for_is_a_plain_block() {
        let mut s = pointed();
        s.paint(false);
        line(&mut s, 1, 2, "\u{10EEEE}");
        s.redraw(&event("flush", vec![]));
        assert_eq!(drawn(&s.paint(false)), ["1,2 ^[0m^[7m ^[0m"]);
    }

    /// Every command that moves the cursor says where it went, and an error says nothing.
    #[test]
    fn where_the_cursor_is_comes_back_with_the_move() {
        let there = Value::Array(vec![12.into(), 3.into()]);
        assert_eq!(placed(Some(&there)), Some((12, 3)));
        for none in [
            Value::Nil,
            Value::Array(vec![]),
            Value::Array(vec![0.into(), 0.into()]),
        ] {
            assert_eq!(placed(Some(&none)), None);
        }
        assert_eq!(placed(None), None);
        // Half a page is ctrl-d and ctrl-u, by their numbers: no key is spelled to Neovim.
        assert!(MOVE.contains("'gj', 'gk', '\\4', '\\21', 'gg', 'G'"));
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
