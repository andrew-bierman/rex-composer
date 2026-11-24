-- Entrypoint for rex-composer.
--
--   rex config check init.lua
--   rex do init.lua --action composer_open        (in a pane: opens the composer)
--
-- In your own config, install the binary (`mise run install`), put
-- lua/rex_composer.lua beside your init.lua, and call setup{} there:
--
--   require("rex_composer").setup{ key = "ctrl+alt+e" }
--
-- When loaded directly (as above) this file finds the module next to itself.
local ok, mod = pcall(require, "rex_composer")
if not ok then
  -- Not on the require path: load the sibling file by path.
  local dir = (debug and debug.getinfo and debug.getinfo(1, "S").source:match("^@(.*)/[^/]*$")) or "."
  mod = dofile(dir .. "/lua/rex_composer.lua")
end
return mod.setup{}
