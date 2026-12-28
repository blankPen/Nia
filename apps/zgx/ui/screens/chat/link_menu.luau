-- A chat's links' context menus where they aren't the web's (ds/markdown's
-- `link_menu`; ds/links makes the entries):
--   a chat mentioned   Open, Copy link (its Nia link, `nia://open/…`)
--   a file in its folder   Open, Open in default app (the chat on this Mac),
--                          Reveal in Finder (this Mac), Copy path (its whole
--                          path, on the chat's device)
--   an HTML page           Open (the browser's), Open in File Viewer, Reveal,
--                          Copy path
--   a file outside it      Open, Open in default app (this Mac), Reveal in
--                          Finder (this Mac), Copy path
-- Anything else that isn't a file (a `#section`, a link still arriving) has
-- none: the message's own menu shows.
--
--   transcript { open_link = open, link_menu = LinkMenu(open, function() return store.session:peek() end) }

local ds = require("@ds")
local Links = require("@ds/links")
local FileLinks = require("@app/screens/chat/file_links")
local sessions = require("@account/sessions")
local files = require("@app/screens/files/api")

local function base_name(path: string): string
	return string.match(path, "([^/]+)/?$") or path
end

return function(open: (target: string, external: boolean?, viewer: boolean?) -> (), session: () -> any?): (target: string) -> { Links.Entry }?
	return function(target: string): { Links.Entry }?
		local chat = string.match(target, "^nia%-chat:([%w%-_]+)$")
		if chat then
			return Links.chat {
				open = function()
					open(target)
				end,
				copy = function()
					sessions.link(chat):after(function(link: any)
						if type(link) == "string" then
							Links.copy(link)
						end
					end, function()
						ds.toast.show { title = ui.t("ds.links.link_not_ready"), tone = "danger" }
					end)
				end,
			}
		end
		local issue = string.match(target, "^nia%-issue:(.+)$")
		if issue then
			return Links.other(issue, function()
				open(target)
			end)
		end
		if Links.web(target) then
			return nil
		end
		local s = session()
		local cwd = if s then s.cwd else nil
		local r = FileLinks.resolve(target, cwd)
		if not r then
			return {}
		end
		local path = r.path
		local html = FileLinks.is_html(path)
		if r.outside then
			-- (A file outside the session's folder: opens in the panel on this
			-- Mac, read-only; with the system's app from the menu. Another
			-- device's can only be copied.)
			local here = s ~= nil and (s.device == nil or s.device == sessions.now:peek().here)
			return Links.file {
				open = function()
					open(target)
				end,
				open_viewer = if html
					then function()
						open(target, false, true)
					end
					else nil,
				open_default = if here and s and not html
					then function()
						open(target, true)
					end
					else nil,
				reveal = if here and s
					then function()
						files.reveal_path({ chat = s.id, device = s.device }, path):after(function() end, function()
							ds.toast.show { title = ui.t("files.workspace.not_revealed", { name = base_name(path), platform = ds.Locale.platform() }), tone = "danger" }
						end)
					end
					else nil,
				path = path,
			}
		end
		local here = s ~= nil and (s.device == nil or s.device == sessions.now:peek().here)
		return Links.file {
			open = function()
				open(target)
			end,
			open_viewer = if html
				then function()
					open(target, false, true)
				end
				else nil,
			open_default = if here and s and not html
				then function()
					open(target, true)
				end
				else nil,
			reveal = if here and s and cwd
				then function()
					files.reveal({ chat = s.id, device = s.device, root = cwd }, path):after(function() end, function()
						ds.toast.show { title = ui.t("files.workspace.not_revealed", { name = base_name(path), platform = ds.Locale.platform() }), tone = "danger" }
					end)
				end
				else nil,
			path = if cwd then `{(string.gsub(cwd, "/+$", ""))}/{path}` else path,
		}
	end
end
