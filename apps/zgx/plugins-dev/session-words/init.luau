-- Session words: session-status (a word in a chat's header for what its
-- session is doing), in Nia's language. Its words are its own,
-- locales/<locale>.json (en.json the source), shown with nia.t: they
-- follow Settings → General → Language as it changes, and a language the
-- plugin lacks falls back to its English.

local nia = require("./nia")("session-words")

local KEYS: { [string]: string } = {
	working = "status.working",
	input = "status.input",
	approval = "status.approval",
	failed = "status.failed",
	done = "status.done",
}

nia.place {
	at = "#page-title",
	after = function(): Node
		local id = nia.need("session").id
		return ui.text {
			id = "session-words",
			function(): string
				local key = KEYS[nia.context_of("session", id).status or ""]
				return if key then nia.s(key) else ""
			end,
			text_size = "$font.size.sm",
			color = "$text.secondary",
		}
	end,
}
