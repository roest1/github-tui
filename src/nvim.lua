-- Settings for the Neovim that draws READMEs where the user's own has no
-- scaled_markdown.nvim (see nvim.rs). GitHub's look, from its Primer colors
-- and its heading sizes, with no icon that needs a Nerd Font.
--
-- The version is a commit that has been looked at: this is a program fetched
-- and run on somebody else's machine. It is on ETieppo's master, and
-- has everything this file sets.
local name, commit = 'scaled_markdown.nvim', '4f10cbf2384c5f47599339c2e0b0e96a3619eb85'
vim.pack.add({
  { src = 'https://github.com/ETieppo/' .. name, version = commit },
}, { confirm = false, load = function() end })
-- `add` leaves a plugin that is already on the disk at the commit it has, so somebody who had
-- the one before would keep it. Before it is loaded, or the old code would run beside the new.
-- Without a network the old one is what there is, and it draws too.
if vim.pack.get({ name }, { info = false })[1].rev ~= commit then
  pcall(vim.pack.update, { name }, { force = true })
end
vim.cmd.packadd(name)

local gh = vim.o.background == 'light'
    and {
      fg = '#1f2328', muted = '#59636e', border = '#d1d9e0', accent = '#0969da',
      success = '#1a7f37', done = '#8250df', attention = '#9a6700', danger = '#d1242f',
    }
  or {
    fg = '#f0f6fc', muted = '#9198a1', border = '#3d444d', accent = '#4493f8',
    success = '#3fb950', done = '#ab7df8', attention = '#d29922', danger = '#f85149',
  }

-- The terminal's own background, as the rest of the screen has.
for _, group in ipairs { 'Normal', 'NormalNC', 'EndOfBuffer' } do
  vim.api.nvim_set_hl(0, group, { fg = gh.fg })
end
vim.api.nvim_set_hl(0, '@markup.quote', { fg = gh.muted })
vim.api.nvim_set_hl(0, '@markup.raw', { fg = gh.fg })
-- A link in a heading, in the link color as on GitHub (`link_color` below).
vim.api.nvim_set_hl(0, 'ScaledMarkdownHeadingLink', { fg = gh.accent, bold = true })

require('scaled_markdown').setup {
  max_width = 90,
  reveal = { cursor_line = false },
  window_options = { concealcursor = 'n' },
  mods = {
    heading = {
      style = 'accent',
      icon = '',
      fg = gh.fg,
      -- What GitHub's font list comes to on Linux.
      graphics = { font = 'Liberation Sans:bold' },
      link_color = true,
      h1 = { graphics = { line_height = 2 } },
      h2 = { graphics = { line_height = 1.5 } },
      h3 = { graphics = { line_height = 1.25 } },
      h4 = { graphics = { line_height = 1 } },
      h5 = { graphics = { line_height = 0.875 } },
      h6 = { graphics = { line_height = 0.85 }, fg = gh.muted },
    },
    list = { l1 = { icon = '•' }, l2 = { icon = '◦' }, l3 = { icon = '▪' }, l4 = { icon = '▪' } },
    checkbox = { unchecked = { icon = '☐' }, checked = { icon = '☑', fg = gh.accent } },
    quote = {
      bar = '▎',
      fg = gh.border,
      NOTE = { icon = '', fg = gh.accent },
      TIP = { icon = '', fg = gh.success },
      IMPORTANT = { icon = '', fg = gh.done },
      WARNING = { icon = '', fg = gh.attention },
      CAUTION = { icon = '', fg = gh.danger },
    },
    code_block = { icon = '', fg = gh.border },
    table = {
      fg = gh.fg,
      row_underline = { enabled = true, fg = gh.border },
      row_stripes = { enabled = false },
    },
    link = { icon = '', fg = gh.accent, autolink = { icon = '' } },
    link_reference = { icon = '' },
    -- Its padding is for a background, and behind the terminal's own there is none to see.
    inline_code = { delimiter_replacement = '', padding = '' },
    image = { icon = '▣ ' },
    thematic_break = { character = '━', fg = gh.border },
  },
}
