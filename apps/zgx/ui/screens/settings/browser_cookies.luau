-- Settings → Browser → Import browser cookies: reads the cookies the
-- browsers on this Mac already hold (src/browser_cookies.rs,
-- crates/browser-cookies) and copies them into the built-in browser's
-- profile for the account signed in here, so sites already signed in there
-- open signed in here. The host lists each browser's store and its state
-- (`browser.cookies.scan`) and imports one (`browser.cookies.import`);
-- macOS may ask for Full Disk Access (the browsers' folders) and the
-- Keychain (Chrome, Edge and Arc's Safe Storage key) before a store can be
-- read. Nothing leaves this Mac.

local ds = require("@ds")
local host = require("@app/screens/settings/host")
local visits = require("@app/screens/settings/visits")
local data = require("@app/screens/panel/browser_data")

local M = {}

-- The last scan's answer: { supported, browsers = { { id, name, status,
-- profiles, cookies } } }, nil until it comes.
local scan = ui.state("settings_browser_cookies_scan", nil :: any)
local scan_failed = ui.state("settings_browser_cookies_scan_failed", false)
-- The browser being imported ("chrome", …), "" while none is.
local busy = ui.state("settings_browser_cookies_busy", "")
-- What the last import brought: { name, imported, profiles, expired, failed }.
local result = ui.state("settings_browser_cookies_result", nil :: any)
-- Why the last import failed: { name, code } ("permission", "keychain",
-- "not_found", "unsupported", "failed").
local failure = ui.state("settings_browser_cookies_error", nil :: any)

local function load()
	host.call("browser.cookies.scan"):after(function(answer: any)
		ui.batch(function()
			scan_failed:set(false)
			scan:set(answer)
		end)
	end, function()
		scan_failed:set(true)
	end)
end

function M.rescan()
	scan_failed:set(false)
	visits.again("browser_cookies", load)
end

local function import_from(item: any)
	local profile = data.profile()
	if not profile or busy:peek() ~= "" then
		return
	end
	busy:set(item.id)
	result:set(nil)
	failure:set(nil)
	host.call("browser.cookies.import", { browser = item.id, profile = profile }):after(function(answer: any)
		ui.batch(function()
			busy:set("")
			result:set({
				name = item.name,
				imported = answer.imported or 0,
				profiles = answer.profiles or 0,
				expired = answer.expired or 0,
				failed = answer.failed or 0,
			})
		end)
	end, function(err: any)
		ui.batch(function()
			busy:set("")
			failure:set({ name = item.name, code = (err and err.message) or "failed" })
		end)
	end)
end

local browsers = ui.computed(function(): { any }
	local s = scan:get()
	return if s and s.browsers then s.browsers else {}
end)

local function any_status(status: string): boolean
	for _, b in browsers:get() do
		if b.status == status then
			return true
		end
	end
	return false
end

local function status_text(item: any): string
	if item.status == "ready" then
		if (item.cookies or 0) == 0 then
			return ui.t("settings.browser.cookies.status.empty", { browser = item.name }):get()
		end
		return ui.t("settings.browser.cookies.status.ready", { cookies = item.cookies, profiles = item.profiles }):get()
	end
	return ui.t("settings.browser.cookies.status." .. tostring(item.status)):get()
end

local function browser_row(item: any, _i: number, now: State<any>): Node
	-- (Rows keep their node across scans by key, so read the item as it
	-- is now: its state may have changed since the row was built.)
	local function current(): any
		return now:get()
	end
	local function importing(): boolean
		return busy:get() == item.id
	end
	local function can_import(): boolean
		local it = current()
		return busy:get() == "" and it.status == "ready" and (it.cookies or 0) > 0 and data.profile() ~= nil
	end
	return ds.Settings.Row {
		truncate = true,
		label = item.name,
		description = function(): string
			return status_text(current())
		end,
		control = ui.div {
			id = `settings-browser-cookies-import-{item.id}`,
			ds.Button {
				tone = "secondary",
				size = "sm",
				busy = importing,
				disabled = function(): boolean
					return not can_import()
				end,
				on_click = function()
					import_from(current())
				end,
				ui.text { ui.t("settings.browser.cookies.import") },
			},
		},
	}
end

local function imported_body(): string
	local r = result:get()
	if not r then
		return ""
	end
	local parts = { ui.t("settings.browser.cookies.imported_body", { n = r.imported }):get() }
	if r.expired > 0 then
		table.insert(parts, ui.t("settings.browser.cookies.imported_expired", { n = r.expired }):get())
	end
	if r.failed > 0 then
		table.insert(parts, ui.t("settings.browser.cookies.imported_failed", { n = r.failed }):get())
	end
	table.insert(parts, ui.t("settings.browser.cookies.imported_reload"):get())
	return table.concat(parts, " ")
end

local function imported_title(): string
	local r = result:get()
	return if r then ui.t("settings.browser.cookies.imported_title", { browser = r.name }):get() else ""
end

local function failure_title(): string
	local f = failure:get()
	return if f then ui.t("settings.browser.cookies.failed_title", { browser = f.name }):get() else ""
end

local function failure_body(): string
	local f = failure:get()
	if not f then
		return ""
	end
	local code = tostring(f.code)
	if code == "unsupported" then
		return ui.t("settings.browser.cookies.failed_unsupported"):get()
	end
	if code ~= "not_found" and code ~= "permission" and code ~= "keychain" then
		code = "failed"
	end
	return ui.t("settings.browser.cookies.failed_" .. code, { browser = f.name }):get()
end

function M.section(): Node
	visits.once("browser_cookies", load)
	return ds.Settings.Section {
		title = ui.t("settings.browser.cookies.section"),
		description = ui.t("settings.browser.cookies.description"),
		trail = ds.Button {
			id = "settings-browser-cookies-rescan",
			tone = "ghost",
			size = "sm",
			on_click = function()
				M.rescan()
			end,
			ui.text { ui.t("settings.browser.cookies.rescan") },
		},
		ds.Callout {
			tone = "info",
			title = ui.t("settings.browser.cookies.privacy_title"),
			body = ui.t("settings.browser.cookies.privacy_body"),
		},
		ui.show(function(): boolean
			local s = scan:get()
			return s ~= nil and s.supported == false
		end, ds.Callout {
			tone = "warning",
			title = ui.t("settings.browser.cookies.platform"),
		}),
		ui.show(function(): boolean
			return scan_failed:get()
		end, ds.Callout {
			tone = "warning",
			title = ui.t("settings.browser.cookies.scan_failed_title"),
			body = ui.t("settings.browser.cookies.scan_failed_body"),
			action = {
				label = ui.t("settings.browser.cookies.rescan"),
				on_click = function()
					M.rescan()
				end,
			},
		}),
		ui.show(function(): boolean
			local s = scan:get()
			return s ~= nil and s.supported and not any_status("ready") and any_status("permission")
		end, ds.Callout {
			tone = "warning",
			title = ui.t("settings.browser.cookies.permission_title"),
			body = ui.t("settings.browser.cookies.permission_body"),
			action = {
				label = ui.t("settings.browser.cookies.rescan"),
				on_click = function()
					M.rescan()
				end,
			},
		}),
		ui.show(function(): boolean
			local s = scan:get()
			return s ~= nil and s.supported and not any_status("ready") and not any_status("permission")
		end, ds.Callout {
			tone = "warning",
			title = ui.t("settings.browser.cookies.none_title"),
			body = ui.t("settings.browser.cookies.none_body"),
			action = {
				label = ui.t("settings.browser.cookies.rescan"),
				on_click = function()
					M.rescan()
				end,
			},
		}),
		ds.Settings.Each(browsers, browser_row, {
			key = function(item: any): string
				return item.id
			end,
		}),
		ui.show(function(): boolean
			local r = result:get()
			return r ~= nil and (r.failed or 0) == 0
		end, ds.Callout {
			tone = "success",
			title = imported_title,
			body = imported_body,
		}),
		ui.show(function(): boolean
			local r = result:get()
			return r ~= nil and (r.failed or 0) > 0
		end, ds.Callout {
			tone = "warning",
			title = imported_title,
			body = imported_body,
		}),
		ui.show(function(): boolean
			local f = failure:get()
			return f ~= nil and f.code ~= "not_found" and f.code ~= "unsupported"
		end, ds.Callout {
			tone = "danger",
			title = failure_title,
			body = failure_body,
		}),
		ui.show(function(): boolean
			local f = failure:get()
			return f ~= nil and (f.code == "not_found" or f.code == "unsupported")
		end, ds.Callout {
			tone = "warning",
			title = failure_title,
			body = failure_body,
		}),
	}
end

return M
