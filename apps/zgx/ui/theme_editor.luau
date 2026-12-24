-- A real, independently movable window. It wears a stable base theme so
-- even an unreadable experiment can be reset or cancelled.
ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local editor = require("@app/screens/themes/editor")
local info = ui.shared("themes.editor", nil :: any):peek()
ui.locale:set(info.locale)
ui.theme.follow_system(false)
ui.theme.current:set(`nia-{info.kind}`)
ui.command { id = "editor.close", title = ui.t("common.cancel"):get(), key = "cmd+w", run = editor.host.cancel }

return editor.View { info = info }
