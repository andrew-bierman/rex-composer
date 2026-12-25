std = "luajit"
globals = { "rex" } -- provided by the Rex runtime
max_line_length = false
-- The unit tests stub these to stand in for the Rex runtime.
files["tests/"] = { globals = { "os", "io", "debug", "dofile" } }
