-- Keep going's window: says what its service did, in a toast. The work is
-- the service's (service.luau), which runs with no window open.

local nia = require("./nia")("keep-going")

nia.service():on("continued", function(e)
	local title = e.chat
	local session = nia.sessions()[e.chat]
	if session and session.title then
		title = session.title
	end
	nia.toast(`Sent "continue" to {title}.`)
end)
