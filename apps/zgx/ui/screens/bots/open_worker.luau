-- A ticket's worker chat opens in its Bot's right panel, as a tab beside the
-- Issues tab — the worker never replaces the main session page. The Bot's
-- home chat is the session whose panel holds the worker; a worker already
-- open there comes to the front instead of opening twice.

local route = require("@app/screens/shell/route")
local bots = require("@account/bots")
local state = require("@app/screens/panel/state")
local toast = require("@ds/toast")

local shell_view: any = nil
do
	local ok, found = pcall(function()
		return (require :: any)("@app/screens/shell/view")
	end)
	if ok then
		shell_view = found
	end
end

local M = {}

function M.open(ticket: any): boolean
	local chat = ticket.workerChatId
	if not chat or chat == "" then
		return false
	end
	local bot = bots.bot(ticket.botId)
	local home = bot and bot.homeChatId
	if not home or home == "" then
		return false
	end
	local key = "chat:" .. home
	route.open_session(home)
	for _, t in state.of(key).tabs do
		if t.kind == "worker" and t.chat == chat then
			state.activate(key, t.id)
			if shell_view and shell_view.set_files then
				shell_view.set_files(true)
			end
			return true
		end
	end
	local code = bots.code(ticket)
	local title = string.format("%s · %s", code, ticket.title or "")
	state.open(key, "worker", { chat = chat, title = title })
	if shell_view and shell_view.set_files then
		shell_view.set_files(true)
	end
	return true
end

-- Opens the ticket named by an issue reference (`NIA-42`, whatever case)
-- the way an Issues row does. A reference that isn't one of the Bot's
-- tickets says so instead of guessing; one with no worker says why.
function M.open_ref(id: string): boolean
	local wanted = string.upper(string.match(id, "^%s*(.-)%s*$") or "")
	if wanted == "" then
		return false
	end
	local found: any = nil
	for _, ticket in bots.tickets:get() do
		if string.upper(bots.code(ticket)) == wanted or string.upper(ticket.id or "") == wanted then
			found = ticket
			break
		end
	end
	if not found then
		toast.show { title = ui.t("bots.issues.not_found", { id = wanted }):get() }
		return false
	end
	if found.workerChatId and found.workerChatId ~= "" and M.open(found) then
		return true
	end
	if found.needNote and found.needNote ~= "" then
		toast.show {
			title = ui.t("bots.issues.blocked_title", { id = bots.code(found) }):get(),
			body = found.needNote,
			tone = "danger",
			duration = 8000,
		}
	else
		toast.show { title = ui.t("bots.issues.no_worker"):get() }
	end
	return false
end

return M
