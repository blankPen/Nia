-- The session page's files pane, mounted on its own over a disk made up
-- in ui/files_stub.luau, with one file in an encoding the engine reads but
-- will not write back (GB18030, as Chinese Windows writes it). The pane
-- tests/files_gb18030.test.luau drives.
-- Here, beside app.luau, as a mounted script loads modules from its own
-- directory down.
require("@app/test_english")

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local stub = require("@app/files_stub")
local Files = require("@app/screens/files")

-- The file, on the disk before the pane is mounted (the pane lists what is
-- there when it opens).
stub.add_file("gbk.txt", "你好，世界\n")

-- The session open, as the shell's route gives it.
local session = ui.state("test_files_session", { id = "chat-1", cwd = "/proj" } :: any)

return ui.column {
	w_full = true,
	h_full = true,
	Files.Pane {
		session = session,
		project = { id = "p1", path = "/proj", name = "proj" },
		w_full = true,
		h_full = true,
	},
}
