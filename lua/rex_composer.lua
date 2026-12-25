-- rex-composer: open a multi-line composer in a split next to the focused pane.
--
-- The Lua side stays tiny on purpose: it registers one action that splits the
-- pane and starts the Rust sidecar, passing it the block it came from. Editing,
-- history and sending all live in the sidecar (see docs/DESIGN.md).
--
-- Docs used (https://www.superlogical.com/rex/docs/):
--   customize/actions.md       rex.action, args schema, ctx fields, 30 s limit
--   customize/keyboard-shortcuts.md  rex.bind (a key-bound function gets 5 s)
--   reference/lua.md           rex.exec, rex.layout.block, rex.session.new_split

local M = {}

local TERMINAL = "com.superlogical.terminal.shell" -- reference/lua.md, "rex.layout"

local defaults = {
  action = "composer_open", -- action names: lowercase letters, digits, underscores
  bin = nil,                -- path of the rex-composer (or rex-composer-pixel) binary
  renderer = "tui",         -- "tui", "pixel", or "auto"
  placement = "auto",       -- "auto", "panel", or "split"
  panel_bounds = { 0.12, 0.56, 0.76, 0.36 }, -- normalized { x, y, w, h } for floating panel
  transparent = true,       -- enable transparent PixelGUI WebView window
  theme = nil,              -- optional PixelGUI theme preset name
  key = nil,                -- optional key to bind, e.g. "ctrl+alt+e"
  ratio = 0.75,             -- share of the space the original pane keeps
  after = "close",          -- "close" or "stay"
  confirm = "auto",         -- "auto", "always" or "never"
  enter = true,             -- false: plain Enter only pastes
  enter_delay_ms = 80,
  agents = {},              -- extra process names to treat as agents
  ledger_dir = nil,
  history_file = nil,
  no_history = false,       -- true: never write the composer's own history
  mouse = true,             -- false: leave mouse capture off (terminal-native selection)
  editor = "auto",          -- "auto", "builtin", "edit", "msedit", "micro", "fresh", or custom command
}

local function expand_home(path, home)
  if type(path) ~= "string" then return path end
  home = home or (os.getenv and os.getenv("HOME"))
  if home and path:sub(1, 2) == "~/" then return home .. path:sub(2) end
  return path
end

local function default_exists(path)
  local f = io.open(path, "rb")
  if f then
    f:close()
    return true
  end
  return false
end

-- Resolve a bare binary name (e.g. "rex-composer") under minimal launchd/systemd
-- PATH (/usr/bin:/bin). Checks PATH first, then standard user/package bin dirs.
function M.resolve_binary(bin, env)
  if type(bin) ~= "string" or bin == "" then return bin end
  env = env or {}
  local home = env.home
  if home == nil then home = os.getenv and os.getenv("HOME") end
  local expanded = expand_home(bin, home)
  if expanded:find("/", 1, true) then return expanded end

  local exists = env.exists or default_exists
  local path_env = env.path
  if path_env == nil then path_env = (os.getenv and os.getenv("PATH")) or "" end
  for dir in path_env:gmatch("[^:]+") do
    local candidate = dir .. "/" .. expanded
    if exists(candidate) then return candidate end
  end

  local fallbacks = {}
  if type(env.prefix) == "string" and env.prefix ~= "" then
    fallbacks[#fallbacks + 1] = env.prefix .. "/bin/" .. expanded
  end
  local amber_prefix = env.amber_prefix
  if amber_prefix == nil then amber_prefix = os.getenv and os.getenv("AMBER_PREFIX") end
  if type(amber_prefix) == "string" and amber_prefix ~= "" then
    fallbacks[#fallbacks + 1] = amber_prefix .. "/bin/" .. expanded
  end
  local xdg_data_home = env.xdg_data_home
  if xdg_data_home == nil then xdg_data_home = os.getenv and os.getenv("XDG_DATA_HOME") end
  if type(xdg_data_home) == "string" and xdg_data_home ~= "" then
    fallbacks[#fallbacks + 1] = xdg_data_home .. "/rex/plugins/.amber/bin/" .. expanded
  end
  if home and home ~= "" then
    fallbacks[#fallbacks + 1] = home .. "/.local/share/rex/plugins/.amber/bin/" .. expanded
    fallbacks[#fallbacks + 1] = home .. "/.local/bin/" .. expanded
    fallbacks[#fallbacks + 1] = home .. "/.bun/bin/" .. expanded
    fallbacks[#fallbacks + 1] = home .. "/.cargo/bin/" .. expanded
  end
  fallbacks[#fallbacks + 1] = "/opt/homebrew/bin/" .. expanded
  fallbacks[#fallbacks + 1] = "/usr/local/bin/" .. expanded
  for _, candidate in ipairs(fallbacks) do
    if exists(candidate) then return candidate end
  end
  return expanded
end

-- Command line for the sidecar. Pure, so it can be checked without a server.
function M.command(o, ctx)
  local cmd = { o.bin, "--target", ctx.block_id, "--session", ctx.session_id,
    "--after", o.after, "--confirm", o.confirm,
    "--enter-delay-ms", tostring(o.enter_delay_ms) }
  if not o.enter then cmd[#cmd + 1] = "--no-enter" end
  for _, a in ipairs(o.agents) do cmd[#cmd + 1] = "--agent"; cmd[#cmd + 1] = a end
  if o.ledger_dir and o.ledger_dir ~= "" then cmd[#cmd + 1] = "--ledger-dir"; cmd[#cmd + 1] = expand_home(o.ledger_dir) end
  if o.no_history then cmd[#cmd + 1] = "--no-history" end
  if o.mouse == false then cmd[#cmd + 1] = "--no-mouse" end
  if o.history_file and o.history_file ~= "" then cmd[#cmd + 1] = "--history-file"; cmd[#cmd + 1] = expand_home(o.history_file) end
  if o.editor and o.editor ~= "" then
    local ed = expand_home(o.editor)
    if ed ~= "auto" and ed ~= "builtin" and not ed:find("%s") and not ed:find("/", 1, true) then
      ed = M.resolve_binary(ed)
    end
    cmd[#cmd + 1] = "--editor"
    cmd[#cmd + 1] = ed
  end
  return cmd
end

-- Command line for the PixelGUI host. Pure, so it can be checked without a server.
function M.pixel_command(o, ctx, pixel_bin)
  local cmd = {
    pixel_bin,
    "open",
    "--target",
    ctx.block_id,
    "--session",
    ctx.session_id,
    "--after",
    o.after,
    "--confirm",
    o.confirm,
    "--enter-delay-ms",
    tostring(o.enter_delay_ms),
  }
  if not o.enter then cmd[#cmd + 1] = "--no-enter" end
  for _, a in ipairs(o.agents) do cmd[#cmd + 1] = "--agent"; cmd[#cmd + 1] = a end
  if o.transparent then cmd[#cmd + 1] = "--transparent" end
  if o.theme and o.theme ~= "" then
    cmd[#cmd + 1] = "--theme"
    cmd[#cmd + 1] = o.theme
  end
  if o.no_history then cmd[#cmd + 1] = "--no-history" end
  if o.history_file and o.history_file ~= "" then
    cmd[#cmd + 1] = "--history-file"
    cmd[#cmd + 1] = expand_home(o.history_file)
  end
  return cmd
end

local function sanitize_block_id(block_id)
  return (block_id:gsub("[^%w%-_]", "_"))
end

local function active_marker_dirs(history_file)
  local dirs = {}
  if type(history_file) == "string" and history_file ~= "" then
    local expanded = expand_home(history_file)
    local parent = expanded:match("^(.*)/[^/]+$")
    dirs[#dirs + 1] = (parent and parent ~= "" and parent or ".") .. "/active"
    return dirs
  end
  local xdg = os.getenv and os.getenv("XDG_DATA_HOME")
  if type(xdg) == "string" and xdg ~= "" then
    dirs[#dirs + 1] = xdg .. "/rex-composer/active"
  end
  local home = os.getenv and os.getenv("HOME")
  if type(home) == "string" and home ~= "" then
    dirs[#dirs + 1] = home .. "/Library/Application Support/rex-composer/active"
    dirs[#dirs + 1] = home .. "/.local/share/rex-composer/active"
  end
  return dirs
end

local function is_active_composer_block(block_id, history_file)
  local name = sanitize_block_id(block_id)
  for _, dir in ipairs(active_marker_dirs(history_file)) do
    local f = io.open(dir .. "/" .. name, "rb")
    if f then
      local raw = f:read("*a") or ""
      f:close()
      local pid = raw:match("^%s*(%d+)%s*$")
      if pid then
        local res = rex.exec({ "/bin/kill", "-0", pid }, { timeout = 2 })
        if res and res.ok then return true end
      end
    end
  end
  return false
end

local function validate_renderer(renderer)
  if renderer ~= "tui" and renderer ~= "pixel" and renderer ~= "auto" then
    error("composer_open: invalid renderer=" .. tostring(renderer) .. " (expected 'tui', 'pixel', or 'auto')", 0)
  end
end

local function validate_placement(placement)
  if placement ~= "auto" and placement ~= "panel" and placement ~= "split" then
    error("composer_open: invalid placement=" .. tostring(placement) .. " (expected 'auto', 'panel', or 'split')", 0)
  end
end

local function validate_panel_bounds(bounds)
  if type(bounds) ~= "table" or #bounds ~= 4 then
    error("composer_open: panel_bounds must be a 4-element array { x, y, w, h }", 0)
  end
  for i = 1, 4 do
    local v = bounds[i]
    if type(v) ~= "number" or v < 0 or v > 1 then
      error("composer_open: panel_bounds[" .. i .. "] must be a number between 0 and 1, got " .. tostring(v), 0)
    end
  end
  if bounds[3] <= 0 or bounds[4] <= 0 then
    error("composer_open: panel_bounds width and height must be > 0", 0)
  end
end

local function validate_send_options(o)
  if o.confirm ~= "auto" and o.confirm ~= "always" and o.confirm ~= "never" then
    error("composer_open: invalid confirm=" .. tostring(o.confirm) .. " (expected 'auto', 'always', or 'never')", 0)
  end
  local delay = o.enter_delay_ms
  if type(delay) ~= "number" or delay < 0 or delay % 1 ~= 0 then
    error("composer_open: enter_delay_ms must be a whole number of milliseconds, got " .. tostring(delay), 0)
  end
  if type(o.agents) ~= "table" then
    error("composer_open: agents must be a list of process names, got " .. type(o.agents), 0)
  end
  for _, a in ipairs(o.agents) do
    if type(a) ~= "string" then
      error("composer_open: agents must be a list of process names, got a " .. type(a), 0)
    end
  end
end

-- The binary for a renderer. `bin` names one of the two programs, and each
-- rejects the other's arguments, so it only applies to the renderer it is for.
local function binary_for(renderer, raw_bin, prefix)
  local is_pixel = raw_bin ~= nil and raw_bin:match("%-pixel$") ~= nil
  local name = renderer == "pixel" and "rex-composer-pixel" or "rex-composer"
  if raw_bin and is_pixel == (renderer == "pixel") then name = raw_bin end
  return M.resolve_binary(name, { prefix = prefix })
end

-- Pure placement resolver: "panel" when placement=="panel" or ("auto" with PixelGUI), else "split".
function M.resolve_placement(o, use_pixel)
  local placement = o and o.placement or "auto"
  if placement == "panel" then return "panel" end
  if placement == "auto" and use_pixel then return "panel" end
  return "split"
end

function M.setup(opts, ctx)
  local o = {}
  for k, v in pairs(defaults) do o[k] = v end
  for k, v in pairs(opts or {}) do o[k] = v end
  validate_renderer(o.renderer)
  validate_placement(o.placement)
  validate_panel_bounds(o.panel_bounds)
  validate_send_options(o)
  if type(o.transparent) ~= "boolean" then
    error("composer_open: transparent must be a boolean, got " .. type(o.transparent), 0)
  end
  if o.theme ~= nil and type(o.theme) ~= "string" then
    error("composer_open: theme must be a string, got " .. type(o.theme), 0)
  end
  local prefix = type(ctx) == "table" and (ctx.prefix or ctx.plugin_dir) or nil
  local raw_bin = (type(o.bin) == "string" and o.bin ~= "") and o.bin or nil
  o.bin = M.resolve_binary(raw_bin or "rex-composer", { prefix = prefix })

  rex.action{ -- customize/actions.md, "Defining an Action"
    name = o.action,
    title = "Open Composer",
    description = "Compose multi-line text in a split and send it to this pane",
    category = "Composer",
    keywords = "composer prompt editor multiline agent",
    -- Declared so a typo on the CLI is rejected (customize/actions.md, "Arguments").
    args = { ratio = "number?", after = "string?", editor = "string?", renderer = "string?", placement = "string?", theme = "string?" },
    run = function(ctx, args)
      -- ctx.session_id and ctx.block_id are documented ctx fields.
      if not ctx.block_id or not ctx.session_id then
        error("composer needs a pane to write to; run it from a pane", 0)
      end
      -- Running the action inside a composer would aim the new composer at the
      -- old one. Ask the focused block what runs in it; if the call fails, the
      -- sidecar makes the same check itself and refuses.
      -- rex.block.call: reference/lua.md. UNTESTED against a live server beyond
      -- `rex do`; it fills in the focused block, which is ctx.block_id for a hotkey.
      local ok, proc = pcall(rex.block.call, "com.superlogical.terminal", "process", {})
      if ok and type(proc) == "table" then
        for _, p in ipairs({ proc.foreground or {}, proc.child or {} }) do
          for _, f in ipairs({ p.name or "", p.argv0 or "" }) do
            if f:match("rex%-composer") then
              error("this pane is already a composer; run the action from the pane you want to type into", 0)
            end
          end
        end
      end
      if is_active_composer_block(ctx.block_id, o.history_file) then
        error("this pane is already a composer; run the action from the pane you want to type into", 0)
      end

      local run_opts = {}
      for k, v in pairs(o) do run_opts[k] = v end
      run_opts.after = args.after or o.after
      if run_opts.after ~= "close" and run_opts.after ~= "stay" then
        error("composer_open: invalid after=" .. tostring(run_opts.after) .. " (expected 'close' or 'stay')", 0)
      end
      local ratio = args.ratio or o.ratio
      if type(ratio) ~= "number" or ratio <= 0 or ratio >= 1 then
        error("composer_open: ratio must be between 0 and 1, got " .. tostring(ratio), 0)
      end
      run_opts.editor = args.editor or o.editor
      if type(run_opts.editor) ~= "string" or run_opts.editor == "" then
        error("composer_open: editor must be a non-empty string", 0)
      end
      run_opts.renderer = args.renderer or o.renderer
      validate_renderer(run_opts.renderer)
      run_opts.placement = args.placement or o.placement
      validate_placement(run_opts.placement)
      run_opts.theme = args.theme or o.theme
      if run_opts.theme ~= nil and type(run_opts.theme) ~= "string" then
        error("composer_open: theme must be a string, got " .. type(run_opts.theme), 0)
      end

      local command
      local use_pixel = false
      if run_opts.renderer == "pixel" then
        local pixel_bin = binary_for("pixel", raw_bin, prefix)
        local probe, perr = rex.exec({ pixel_bin, "--version" }, { timeout = 3 })
        if probe == nil or not probe.ok then
          error("rex-composer-pixel binary not usable at " .. pixel_bin .. ": " ..
            tostring(perr or (probe and probe.stderr)) .. " (install rex-composer-pixel)", 0)
        end
        use_pixel = true
        command = M.pixel_command(run_opts, ctx, pixel_bin)
      elseif run_opts.renderer == "auto" then
        local pixel_bin = binary_for("pixel", raw_bin, prefix)
        local probe = rex.exec({ pixel_bin, "--version" }, { timeout = 3 })
        if probe ~= nil and probe.ok then
          use_pixel = true
          command = M.pixel_command(run_opts, ctx, pixel_bin)
        else
          local tui_bin = binary_for("tui", raw_bin, prefix)
          local tprobe, tperr = rex.exec({ tui_bin, "--version" }, { timeout = 3 })
          if tprobe == nil or not tprobe.ok then
            error("rex-composer binary not usable at " .. tui_bin .. ": " ..
              tostring(tperr or (tprobe and tprobe.stderr)) .. " (run `mise run install`)", 0)
          end
          run_opts.bin = tui_bin
          command = M.command(run_opts, ctx)
        end
      else
        local tui_bin = binary_for("tui", raw_bin, prefix)
        -- Fail with a readable message instead of a split that closes at once.
        -- rex.exec: reference/lua.md. Bounded well under the 30 s action limit.
        local probe, perr = rex.exec({ tui_bin, "--version" }, { timeout = 3 })
        if probe == nil or not probe.ok then
          error("rex-composer binary not usable at " .. tui_bin .. ": " ..
            tostring(perr or (probe and probe.stderr)) .. " (run `mise run install`)", 0)
        end
        run_opts.bin = tui_bin
        command = M.command(run_opts, ctx)
      end

      -- rex.session.new_layer / new_split: reference/lua.md. focus = true because
      -- the composer must receive the keyboard; prototyping showed focus = false
      -- leaves it unusable.
      local block_layout = rex.layout.block{ -- reference/lua.md, "rex.layout"
        flavor = TERMINAL,
        options = { shell = "none", command = command },
      }
      local result, err
      if M.resolve_placement(run_opts, use_pixel) == "panel" then
        result, err = rex.session.new_layer{
          session_id = ctx.session_id,
          bounds = run_opts.panel_bounds,
          focus = true,
          layout = block_layout,
        }
      else
        result, err = rex.session.new_split{
          anchor_id = ctx.block_id,
          direction = "vertical", -- one above the other
          side = "after",         -- composer goes below the origin
          ratio = ratio,
          focus = true,
          layout = block_layout,
        }
      end
      if err ~= nil then error(err, 0) end
      return result
    end,
  }

  if o.key then rex.bind(o.key, o.action) end -- customize/keyboard-shortcuts.md
  return M
end

return M
