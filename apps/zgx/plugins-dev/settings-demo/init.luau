-- Greeter: a greeting in the title bar ("ui.add", at #titlebar-actions),
-- set up on its own page in Settings (nia-plugin.json's "settings":
-- Nia draws the page and keeps what you set, for this plugin alone).
-- It reads its settings as they change (`nia.setting(id):get()`), and
-- hears each change (`nia.on_setting`), here said in a toast.

local nia = require("./nia")("settings-demo")

local show = nia.setting("show")
local words = nia.setting("words")
local tone = nia.setting("tone")

nia.on_setting(function(id: string, value: any, _was: any)
	nia.toast(`Greeter: {id} is now {tostring(value)}`)
end)

-- What Nia says beside the Greeting: a warning while it says nothing.
local function check_words()
	local said = words:peek() or ""
	if string.match(said, "^%s*$") then
		nia.set_status("words", { badge = "Empty", tone = "warning", text = "Say something, or it greets with nothing." })
	else
		nia.set_status("words", nil)
	end
end
check_words()
nia.on_setting(function(id: string)
	if id == "words" then
		check_words()
	end
end)

nia.place {
	at = "#titlebar-actions",
	after = function(): Node
		return ui.text {
			id = "greeter",
			function(): string
				if not show:get() then
					return ""
				end
				local said = words:get() or ""
				return if tone:get() == "excited" then `{said}!` else said
			end,
			text_size = "$font.size.sm",
			color = "$text.secondary",
		}
	end,
}
