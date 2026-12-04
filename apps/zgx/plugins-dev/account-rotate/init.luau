-- Account rotate's window: says what its service did, in a toast. The work
-- is the service's (service.luau), which runs with no window open; this
-- only tells you while Nia is open.

local nia = require("./nia")("account-rotate")

local service = nia.service()

service:on("rotating", function(e)
	if e.status == "waiting" then
		nia.toast(`Claude Code is at {e.remaining}% ({e.window}). Switching to {e.to} when its chats finish.`)
	end
end)

service:on("rotated", function(e)
	nia.toast(`Claude Code switched to {e.to}.`)
end)

service:on("stuck", function(e)
	nia.toast(`Claude Code is at {e.remaining}% ({e.window}), and no other saved account has more left.`)
end)
