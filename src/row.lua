-- Which row of the screen are the keys on, and where does a key take them? (see nvim.rs)
--
-- Neovim's cursor stands on lines, and two things on the screen are not where its lines are.
-- A table row too wide for the window is a hidden line, and so is a code block's fence, and
-- what shows instead is drawn over the next line that is not hidden. `gj` stopped once on
-- each hidden line, with nothing moving, and then went past all that was drawn at once. So
-- the row is kept here: on a line it is the cursor's, and on a drawn row it is
-- `github_tui_row`, that many rows under the line `after`.
--
-- The first argument is what to do and the second how many times: 0 is only say where the
-- row is, 1 and 2 a row down and up, 3 and 4 half a page, 5 the first row and 6 the last,
-- and 7 goes to the line of the second argument and puts it at the top.
--
-- Answers the line, from 1, and the bytes of it that the row starts with and ends on. For a
-- drawn row, the hidden lines it stands for, first and last, its row of the window from 0,
-- which of the rows drawn there it is, from 1, and what each of them says.
local which, times = ...
local api, fn = vim.api, vim.fn
local last = api.nvim_buf_line_count(0)

-- A picture on the whole pane is a window over the document.
if which == 7 and api.nvim_win_get_config(0).relative ~= '' then
  require('scaled_markdown.core.image.picture_fullscreen').close()
  vim.o.cmdheight = 0
end

local function height(from, to)
  return api.nvim_win_text_height(0, { start_row = from - 1, end_row = to and to - 1 or nil })
end
local function text_rows(line)
  local h = height(line, line)
  return h.all - h.fill
end
-- The next line that shows, from `line` on, that way. 0 or one past the last when none does.
local function shown(line, by)
  while line >= 1 and line <= last and text_rows(line) == 0 do line = line + by end
  return line
end

local function says(chunks)
  local text = {}
  for _, chunk in ipairs(chunks) do text[#text + 1] = chunk[1] end
  return table.concat(text)
end

-- What is drawn between `after`, a line that shows, and the next that does: what each row
-- says, and which of them `j` stops on. None where no line is hidden, since what is drawn
-- there belongs to a line, as the blank half of a tall heading does; and never a border.
local function drawn(after)
  local to = shown(after + 1, 1)
  local run = { after = after, to = to, rows = {}, stops = {} }
  if to == after + 1 then return run end
  local rows = height(after, to <= last and to or nil).fill - height(after, after).fill
  for line = after, math.min(to, last) do
    local marks = api.nvim_buf_get_extmarks(0, -1, { line - 1, 0 }, { line - 1, -1 }, { details = true })
    for _, above in ipairs { true, false } do
      local here = above and line > after or not above and line < to
      for _, mark in ipairs(here and marks or {}) do
        local lines = mark[4].virt_lines
        if lines and (mark[4].virt_lines_above or false) == above then
          for _, chunks in ipairs(lines) do run.rows[#run.rows + 1] = says(chunks) end
        end
      end
    end
  end
  -- Some of it is not on the screen, or something else is. The rows are there all the same.
  if #run.rows ~= rows then
    run.rows = {}
    for i = 1, rows do run.rows[i] = '' end
  end
  for i, row in ipairs(run.rows) do
    local border = row:find('─', 1, true) or row:find('━', 1, true) or row:find('═', 1, true)
    if not border then run.stops[#run.stops + 1] = i end
  end
  return run
end

local at = github_tui_row
if at and (at.after > last or text_rows(at.after) == 0) then at = nil end

local function on_text(line, bottom)
  at = nil
  api.nvim_win_set_cursor(0, { line, bottom and #fn.getline(line) or 0 })
end

-- One row that way. Answers whether there was one.
local function step(by)
  local run
  if at then
    run = drawn(at.after)
    local next
    for _, i in ipairs(run.stops) do
      if by > 0 and i > at.row then next = next or i end
      if by < 0 and i < at.row then next = i end
    end
    if next then
      at = { after = at.after, row = next }
      return true
    end
  else
    local line = fn.line '.'
    local col = fn.col '.'
    pcall(vim.cmd.normal, { by > 0 and 'gj' or 'gk', bang = true })
    if fn.line '.' == line then return fn.col '.' ~= col end
    local after = by > 0 and line or shown(line - 1, -1)
    api.nvim_win_set_cursor(0, { line, col - 1 })
    if after == 0 then return false end
    run = drawn(after)
    if #run.stops > 0 then
      at = { after = after, row = run.stops[by > 0 and 1 or #run.stops] }
      return true
    end
  end
  if by > 0 and run.to > last then return false end
  on_text(by > 0 and run.to or run.after, by < 0)
  return true
end

-- Where the row is in a window that shows `view`, from 1: its first and last row, which are
-- those of all its line when it is on one, since Neovim shows a line whole. And how many rows
-- can still come up from below.
local function placed(view)
  local line = at and at.after or fn.line '.'
  local from = math.min(line, view.topline)
  local top = height(from, view.topline).all - text_rows(view.topline) - view.topfill
  local bottom = height(from, line).all - top
  local first = at and bottom + at.row or bottom - text_rows(line) + 1
  return first, at and first or bottom, height(from).all - top - api.nvim_win_get_height(0)
end

-- Neovim scrolls to a cursor that leaves the window, and over drawn rows it goes too far. So
-- the view is put back as it was, scrolled by the rows it takes, and only then has the
-- cursor on the row.
local was, rows = fn.winsaveview(), api.nvim_win_get_height(0)
local wanted
if which == 1 or which == 2 then
  for _ = 1, times do
    if not step(which == 1 and 1 or -1) then break end
  end
elseif which == 3 or which == 4 then
  wanted = placed(was)
  for _ = 1, times * math.floor(rows / 2) do
    if not step(which == 3 and 1 or -1) then break end
  end
elseif which == 5 then
  on_text(math.min(shown(1, 1), last))
elseif which == 6 then
  on_text(math.max(shown(last, -1), 1), true)
  while step(1) do end
elseif which == 7 then
  on_text(math.min(shown(math.min(times, last), 1), last))
end
if which == 5 or which == 7 then
  vim.cmd.normal { 'zt', bang = true }
  if which == 5 then vim.cmd.normal { '999\25', bang = true } end
elseif which ~= 0 then
  -- How far the view has to go: for half a page as far as takes the row to where it was in
  -- the window, but not past the end of the document.
  local function off(view)
    local first, bottom, below = placed(view)
    if first < 1 then return first - 1 end
    if bottom > rows then return math.min(bottom - rows, first - 1) end
    if not wanted or first < wanted then return wanted and first - wanted or 0 end
    return math.min(first - wanted, math.max(below, 0))
  end
  local lnum, col = fn.line '.', fn.col '.' - 1
  local by = off(was)
  local view = was
  fn.winrestview(was)
  local down = by > 0
  while by ~= 0 and (by > 0) == down do
    -- One at a time: a count takes a wrapped line, however tall, for one.
    vim.cmd.normal { down and '\5' or '\25', bang = true }
    local next = fn.winsaveview()
    if next.topline == view.topline and next.topfill == view.topfill then break end
    view = next
    if not at then api.nvim_win_set_cursor(0, { lnum, col }) end
    by = off(view)
    fn.winrestview(view)
  end
  if not at then api.nvim_win_set_cursor(0, { lnum, col }) end
end

github_tui_row = at
-- Neovim shades the cursor's row, which is another one while a drawn row has the keys. Only
-- set when it changes: Neovim redraws the window for the same value too, some versions of the
-- plugin then draw again, and every draw asks where the row is, without end.
local lit = github_tui_lit == true and not at
if vim.wo.cursorline ~= lit then vim.wo.cursorline = lit end
if at then
  local run = drawn(at.after)
  return { at.after + 1, run.to - 1, placed(fn.winsaveview()) - 1, at.row, run.rows }
end
local view = fn.winsaveview()
vim.cmd 'normal! g0'
local from = api.nvim_win_get_cursor(0)[2]
vim.cmd 'normal! g$'
local to = api.nvim_win_get_cursor(0)
fn.winrestview(view)
return { to[1], from, to[2] }
