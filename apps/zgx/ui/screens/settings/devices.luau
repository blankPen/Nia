-- Settings → Devices: the devices your sessions sync across, one list — this
-- one first, each with its system, the Nia it runs, and whether it's there
-- now or when it last was. Each row's ⋯ renames it in place (every device
-- then shows the name) and takes another one away: gone from the list
-- everywhere and never dialed again, its sessions and projects kept (the
-- engine's `removeDevice`). Not this device (its own Nia writes it back as
-- it starts), and not one online now (its Nia is running, maybe with
-- sessions working, and they'd drop out from under it): Remove says why
-- instead. A device of the group is taken out of the group instead, and the
-- group's key stays: those who stay go on reading the same history, and the
-- sessions the removed device left in the group go with it.
--
-- The list is the engine's (account/sessions `now.devices`) and the group's
-- (the pairing peers), keyed by the device's id, so a device is one row and
-- never two. Before the engine answers, skeleton rows hold its place; with no
-- engine, a callout says so.
--
-- Pairing (docs/plans/2026-12-02-device-pairing.md) is the way in without an
-- account: the two buttons under the list are this device's match code, to
-- read out, and another device's, to type in. Both are said in a dialog of
-- six boxes (screens/settings/pairing_code).

local ds = require("@ds")
local Menu = require("@ds/menu")
local locale = require("@ds/locale")
local toast = require("@ds/toast")
local status = require("@ds/status")
local sessions = require("@account/sessions")
local host = require("@app/screens/settings/host")
local search = require("@app/screens/settings/search")
local rename = require("@app/screens/settings/rename_row")
local pairing_code = require("@app/screens/settings/pairing_code")

local M = {}

M.ID = "devices"
M.TITLE = "Devices"

search.index(M.ID, ui.t("settings.devices.title"), ui.t("settings.devices.terms"), {
	{ key = "devices", title = ui.t("settings.devices.yours.label"), terms = ui.t("settings.devices.yours.terms") },
	{ key = "devices", title = ui.t("settings.devices.rename_one.label"), terms = ui.t("settings.devices.rename_one.terms") },
	{ key = "devices", title = ui.t("settings.devices.remove_one.label"), terms = ui.t("settings.devices.remove_one.terms") },
	{ key = "devices", title = ui.t("settings.pairing.view_code"), terms = ui.t("settings.pairing.view_code_terms") },
	{ key = "devices", title = ui.t("settings.pairing.link_device"), terms = ui.t("settings.pairing.link_device_terms") },
})

local PLATFORMS: { [string]: string } = {
	macos = "macOS",
	linux = "Linux",
	windows = "Windows",
	ios = "iOS",
	android = "Android",
}

-- Renaming: which device (its id; "" none) and the name being typed.
-- Removing: which one is asked about, and whether that's on its way.
local renaming = ui.state("settings_device_renaming", "")
local new_name = ui.state("settings_device_name", "")
local removing = ui.state("settings_device_removing", "")
-- (Its name as it was asked about: the dialog keeps it while it leaves, the
-- device gone by then.)
local removing_name = ui.state("settings_device_removing_name", "")
local removing_open = ui.state("settings_device_removing_open", false)
local removing_busy = ui.state("settings_device_removing_busy", false)
-- Names saved and not yet back from the engine, by device: shown meanwhile,
-- so a rename never flickers back to the old name.
local pending = ui.state("settings_device_pending_names", {} :: { [string]: string })

local function device(id: string): sessions.Device?
	for _, d in sessions.devices:get() or {} do
		if d.id == id then
			return d
		end
	end
	return nil
end

local function trimmed(s: string): string
	return string.match(s, "^%s*(.-)%s*$") or ""
end

local function name_of(d: sessions.Device): string
	return pending:get()[d.id] or d.name
end

local function set_pending(id: string, name: string?)
	pending:set_key(id, name)
end

-- What the engine sends back settles a pending name.
ui.effect(function()
	local waiting = pending:get()
	for id, name in waiting do
		local d = device(id)
		if not d or d.name == name then
			set_pending(id, nil)
		end
	end
end)

-- The relay's address, read once the page opens (declared here because the
-- pairing messages name it).
local relay_url = ui.state("settings_relay_url", "")

-- The address as the messages say it; before it has been read, the page's own
-- word for the relay.
local function relay_where(): string
	local url = relay_url:get()
	if url ~= "" then
		return url
	end
	return ui.t("settings.relay.title"):get()
end

-- Why a change didn't go, in words (an outcome word from the host).
local function why(err: any): string
	local word = if type(err) == "string" then err elseif type(err) == "table" or type(err) == "userdata" then err.message else nil
	if word == "offline" then
		return ui.t("settings.engine.offline"):get()
	elseif word == "relay_unreachable" then
		return ui.t("settings.pairing.relay_unreachable", { relay = relay_where() }):get()
	elseif word == "relay_answer_lost" then
		-- (The relay may have acted: the page must not send the reader after
		-- the address, and it says so before they try again.)
		return ui.t("settings.pairing.relay_answer_lost", { relay = relay_where() }):get()
	elseif word == "online" then
		return ui.t("settings.devices.online_now"):get()
	elseif word == "outdated" then
		return ui.t("settings.engine.outdated"):get()
	end
	return ui.t("settings.devices.try_later"):get()
end

-- ── Pairing (docs/plans/2026-12-02-device-pairing.md) ─────────────────────
--
-- With no accounts, a device joins this device's **group** by showing a
-- six-digit match code here and entering it there. The engine's `Pairing*`
-- methods (local IPC only) mint the code, join the group, and hold the group
-- key; a script only shows the code, enters one, and revokes a device.
--
-- The pairing shows only on engines that run pairing (`NIA_PAIRING=1`);
-- everywhere else `PairingStatus` fails and it stays hidden, so Settings
-- looks exactly as it did.
local pairing = ui.state("settings_pairing", nil :: any)
local pairing_shown = ui.state("settings_pairing_enabled", false)
local pairing_code_state = ui.state("settings_pairing_code", nil :: any)
local pairing_peers = ui.state("settings_pairing_peers", {} :: { any })
local pairing_busy = ui.state("settings_pairing_busy", false)
local pairing_join = ui.state("settings_pairing_join", "")
local pairing_join_error = ui.state("settings_pairing_join_error", "")
local pairing_tick = ui.state("settings_pairing_tick", os.time())
-- The two dialogs: the code to read out, and the one to type in.
local code_open = ui.state("settings_pairing_code_open", false)
local join_open = ui.state("settings_pairing_join_open", false)
-- Revoking a device of the group: which one, and its name.
local revoking = ui.state("settings_pairing_revoking", "")
local revoking_name = ui.state("settings_pairing_revoking_name", "")
local revoking_open = ui.state("settings_pairing_revoking_open", false)

local function pairing_call(method: string, params: any?): any
	-- (Through `host`, so a test can answer the pairing as the engine would.)
	return host.call("settings.engine", { method = method, params = params or {} })
end

-- Latest answer wins: a later refresh discards the earlier one's.
local pairing_asked = 0
local function pairing_refresh()
	pairing_asked += 1
	local mine = pairing_asked
	pairing_call("PairingStatus"):after(function(answer: any)
		if mine ~= pairing_asked then
			return
		end
		ui.batch(function()
			pairing:set(answer)
			pairing_shown:set(true)
			pairing_tick:set(os.time())
		end)
		pairing_call("PairingPeers"):after(function(reply: any)
			if mine == pairing_asked then
				pairing_peers:set((reply or {}).peers or {})
			end
		end, function() end)
	end, function(err: any)
		if mine ~= pairing_asked then
			return
		end
		-- Not a pairing engine ("outdated" is settings.engine's word for a
		-- method an older engine doesn't know; "pairing_disabled" for one
		-- that runs the dev identity): no pairing here, no error shown.
		if not pairing_shown:peek() then
			local word = if type(err) == "table" or type(err) == "userdata" then err.message else err
			if word == "outdated" or word == "pairing_disabled" then
				pairing_shown:set(false)
				return
			end
		end
	end)
end

local function pairing_make_code()
	if pairing_busy:peek() then
		return
	end
	pairing_busy:set(true)
	pairing_call("PairingCode"):after(function(answer: any)
		ui.batch(function()
			pairing_busy:set(false)
			pairing_code_state:set(answer)
			pairing_tick:set(os.time())
		end)
	end, function(err: any)
		pairing_busy:set(false)
		toast.show { title = ui.t("settings.pairing.failed"):get(), body = why(err), tone = "danger" }
	end)
end

-- What a code that wasn't taken says: it was wrong, or it was used already.
local function join_says(err: any): string
	local word = if type(err) == "string" then err elseif type(err) == "table" or type(err) == "userdata" then err.message else nil
	if word == "offline" then
		return ui.t("settings.engine.offline"):get()
	elseif word == "relay_unreachable" then
		return ui.t("settings.pairing.relay_unreachable", { relay = relay_where() }):get()
	elseif word == "relay_answer_lost" then
		return ui.t("settings.pairing.relay_answer_lost", { relay = relay_where() }):get()
	end
	return ui.t("settings.pairing.wrong_code"):get()
end

local function pairing_join_code()
	local text = trimmed(pairing_join:peek())
	if text == "" or pairing_busy:peek() then
		return
	end
	pairing_busy:set(true)
	pairing_call("PairingJoin", { code = text }):after(function(_: any)
		ui.batch(function()
			pairing_busy:set(false)
			pairing_join:set("")
			pairing_join_error:set("")
			join_open:set(false)
		end)
		pairing_refresh()
	end, function(err: any)
		ui.batch(function()
			pairing_busy:set(false)
			-- (The code was wrong: the dialog says so and stays open.)
			pairing_join_error:set(join_says(err))
		end)
	end)
end

local function pairing_revoke(device_id: string)
	if pairing_busy:peek() then
		return
	end
	pairing_busy:set(true)
	pairing_call("PairingRevoke", { deviceId = device_id }):after(function()
		ui.batch(function()
			pairing_busy:set(false)
			revoking_open:set(false)
			revoking:set("")
		end)
		-- (It is out of the group, so it is out of the device list too; the
		-- engine may refuse that while it is still online, and then it goes
		-- on its own when it shuts down.)
		sessions.remove_device(device_id):after(function() end, function() end)
		pairing_refresh()
	end, function(err: any)
		ui.batch(function()
			pairing_busy:set(false)
			revoking_open:set(false)
		end)
		toast.show { title = ui.t("settings.pairing.couldnt_revoke"):get(), body = why(err), tone = "danger" }
	end)
end

local function short_id(id: string?): string
	return string.sub(id or "", 1, 8)
end

-- Seconds left on a code or a claim, as a line ("9:42").
local function left(expires: number?): string
	if not expires then
		return ""
	end
	local remaining = math.max(0, expires - pairing_tick:get())
	return string.format("%d:%02d", math.floor(remaining / 60), remaining % 60)
end

local function save_rename(id: string)
	local name = trimmed(new_name:peek())
	renaming:set("")
	local d = device(id)
	if not d or name == "" or name == name_of(d) then
		return
	end
	set_pending(id, name)
	sessions.rename_device(id, name):after(function() end, function(err: any)
		set_pending(id, nil)
		toast.show { title = ui.t("settings.devices.couldnt_rename"):get(), body = why(err), tone = "danger" }
	end)
	-- (This device's name is also the one the group's other devices read:
	-- the relay keeps that one, so it is told as well.)
	if d.here then
		pairing_call("PairingSetName", { name = name }):after(function() end, function() end)
	end
end

local function remove()
	local id = removing:peek()
	if id == "" or removing_busy:peek() then
		return
	end
	removing_busy:set(true)
	sessions.remove_device(id):after(function()
		ui.batch(function()
			removing_busy:set(false)
			removing_open:set(false)
		end)
	end, function(err: any)
		ui.batch(function()
			removing_busy:set(false)
			removing_open:set(false)
		end)
		toast.show { title = ui.t("settings.devices.couldnt_remove"):get(), body = why(err), tone = "danger" }
	end)
end

-- A device's glyph, by its system (Settings' pages draw devices with it).
function M.icon(platform: string): any
	return if platform == "linux" then "remote-server" elseif platform == "ios" or platform == "android" then "smartphone" else "laptop"
end
local icon_of = M.icon

-- Which computer a per-device page shows (Providers, Plugins): a choice at
-- its title's end once there's more than this one, this one first, one
-- that's away saying so. `shown` is the device shown (nil: this one);
-- choosing one calls `choose` with its id. Built once: its options follow the
-- devices as they come, go and are renamed, and the choice follows
-- `shown`.
-- (`extra`: more choices after the computers, each `{ value, label, icon }`.)
function M.picker(shown: () -> string?, choose: (id: string) -> (), extra: (() -> { any })?): Node
	local function computers(): { sessions.Device }
		return sessions.computers(sessions.devices:get(), true)
	end
	local function here(): string
		for _, d in sessions.devices:get() or {} do
			if d.here then
				return d.id
			end
		end
		return ""
	end
	local function extras(): { any }
		return if extra then extra() else {}
	end
	return ui.show(
		function(): boolean
			return #computers() > 1 or #extras() > 0
		end,
		ui.component(function(): Node
			local chosen = ui.use_state(shown() or here())
			ui.effect(function()
				local id = shown() or here()
				if id ~= chosen:peek() then
					chosen:set(id)
				end
			end)
			return ds.Select {
				value = chosen,
				name = ui.t("settings.providers.device"),
				size = "sm",
				w = 200,
				options = function(): { any }
					local options = {}
					for _, d in computers() do
						table.insert(options, {
							value = d.id,
							label = d.name,
							icon = icon_of(d.platform),
							description = if not d.here and d.online == false then ui.t("settings.devices.offline") else nil,
						})
					end
					for _, e in extras() do
						table.insert(options, e)
					end
					return options
				end,
				on_change = choose,
			}
		end)({})
	)
end

-- The page's clock, which ticks the "last seen" lines over once a minute
-- while the page shows (M.view makes it; its rows read it).
local clock: State<number> = ui.state("settings_devices_clock", 0)

-- ── The one list ──────────────────────────────────────────────────────────
--
-- The engine's devices and the group's peers are the same devices seen two
-- ways, so they are one list: the engine's first (it knows the system, the
-- version and whether the device is there now), the group's added where the
-- engine hasn't heard of them yet.
export type Row = {
	id: string,
	name: string,
	platform: string?,
	here: boolean,
	online: boolean?,
	seen: number?,
	version: string?,
	-- In the group (a peer of the pairing).
	peer: boolean,
}

local function merged(): { Row }
	local out: { Row } = {}
	local by_id: { [string]: Row } = {}
	for _, d in sessions.computers(sessions.devices:get()) do
		local row: Row = {
			id = d.id,
			name = d.name,
			platform = d.platform,
			here = d.here,
			online = d.online,
			seen = d.seen,
			version = d.version,
			peer = false,
		}
		table.insert(out, row)
		by_id[d.id] = row
	end
	for _, p in pairing_peers:get() do
		local id = p.deviceId
		local row = by_id[id]
		if row then
			row.peer = true
			-- (The relay's name is the one the group's devices see; the
			-- device's own name is what this app shows.)
			if row.name == "" then
				row.name = p.name or short_id(id)
			end
		else
			table.insert(out, {
				id = id,
				name = p.name or short_id(id),
				platform = nil,
				here = false,
				-- (No engine row to say whether it is there: the relay's
				-- `last_seen` is the word, read by `online_now`.)
				online = nil,
				seen = p.lastSeen,
				version = nil,
				peer = true,
			})
		end
	end
	return out
end

-- The list the page shows, as a state of its own (a device coming online,
-- renamed, or arriving changes its row alone).
local list = ui.computed(function(): { Row }
	return merged()
end)

-- A peer of the group is there while the relay heard from it lately: it
-- asks the relay every 30 s (its engine's handover watch), so two missed
-- turns in a row mean it has gone.
local PEER_ONLINE_SECS = 90

-- Whether the device is there now. The engine says so for the devices it
-- knows (it hears them every 15 s); for the group's own, the relay's last
-- word is the one there is.
local function online_now(r: Row, now: number): boolean
	if r.here then
		return true
	end
	if r.online ~= nil then
		return r.online
	end
	if r.seen then
		return now - r.seen <= PEER_ONLINE_SECS
	end
	return false
end

-- What the line under a device's name says, in the list's own shape.
local function describe(r: Row, now: number): string
	local parts = {}
	if r.platform then
		table.insert(parts, PLATFORMS[r.platform] or r.platform)
	end
	if r.version then
		table.insert(parts, `v{r.version}`)
	end
	if r.here then
		-- (This device says so in its badge, as the gallery's device rows do.)
	elseif online_now(r, now) then
		table.insert(parts, ui.t("settings.devices.online"):get())
	elseif r.seen then
		table.insert(parts, ui.t("settings.devices.last_seen", { ago = status.ago(math.max(0, now - r.seen)) }):get())
	elseif r.peer then
		table.insert(parts, ui.t("settings.pairing.paired"):get())
	else
		table.insert(parts, ui.t("settings.devices.offline"):get())
	end
	return table.concat(parts, " · ")
end

-- A device's row: its name (a field in its place while renaming), its
-- system and whether it's there, and its ⋯.
local function device_row(_r: Row, _i: number, d: State<Row>): Node
	local id = d:peek().id
	local menu_open = ui.use_state(false)
	local trigger = ui.ref()
	local function editing(): boolean
		return renaming:get() == id
	end
	-- (Back on the ⋯ once a rename is done, so the keyboard carries on.)
	local function refocus()
		ui.after(0, function()
			local el = trigger:peek()
			if el then
				el:focus()
			end
		end)
	end
	local more = ds.IconButton {
		icon = "more-horizontal",
		label = ui.t("settings.devices.more_for", { name = d:peek().name }),
		size = "md",
		tone = "quiet",
		on_click = function()
			menu_open:set(not menu_open:peek())
		end,
	}
	local function online(): boolean
		return online_now(d:get(), clock:get())
	end
	-- (Out of the list: gone from every device's list, its sessions and
	-- projects kept.)
	local remove_row = Menu.Row {
		icon = "trash-bin-minimalistic",
		label = locale.s("settings.devices.remove"),
		danger = true,
		on_click = function()
			menu_open:set(false)
			removing:set(id)
			removing_name:set(d:peek().name)
			removing_open:set(true)
		end,
	}
	-- (Online now: there, saying why it can't go yet.)
	local remove_later = Menu.Row {
		icon = "trash-bin-minimalistic",
		label = locale.s("settings.devices.remove"),
		description = locale.s("settings.devices.remove_online"),
		disabled = true,
	}
	-- (Out of the group: it leaves it, and the sessions it left in the
	-- group go with it. The group's key stays.)
	local revoke_row = Menu.Row {
		icon = "close-circle",
		label = locale.s("settings.pairing.revoke"),
		description = locale.s("settings.pairing.revoke_hint"),
		danger = true,
		on_click = function()
			menu_open:set(false)
			revoking:set(id)
			revoking_name:set(d:peek().name)
			revoking_open:set(true)
		end,
	}
	local menu = ui.menu(Menu.panel {
		open = menu_open,
		anchor = more,
		placement = { side = "bottom", align = "end", offset = 4 },
		w = 232,
		Menu.Group {
			Menu.Row {
				icon = "pen",
				label = locale.s("settings.devices.rename"),
				on_click = function()
					menu_open:set(false)
					new_name:set(d:peek().name)
					renaming:set(id)
				end,
			},
		},
		-- (Never this device: its own Nia writes it back as it starts.)
		if d:peek().here
			then nil
			else ui.column {
				w_full = true,
				Menu.Rule {},
				Menu.Group {
					-- (A device of the group leaves the group; one that is
					-- only in the list is taken out of the list.)
					ui.show(function(): boolean
						return d:get().peer
					end, revoke_row),
					ui.show(function(): boolean
						return not d:get().peer and not online()
					end, remove_row),
					ui.show(function(): boolean
						return not d:get().peer and online()
					end, remove_later),
				},
			},
	})
	local icon = icon_of(d:peek().platform or "")
	return rename.Row {
		row = ds.Settings.Row {
			label = function(): string
				local r = d:get()
				local known = device(r.id)
				if known then
					return name_of(known)
				end
				return r.name
			end,
			description = function(): string
				return describe(d:get(), clock:get())
			end,
			lead = rename.lead(icon),
			-- (Right after the name: whether the device is there, at a glance —
			-- green while it is, red while it isn't — and this device's badge.)
			badge = ui.row {
				gap = "$space.2",
				items = "center",
				ds.Dot {
					size = 8,
					color = function(): string
						if online_now(d:get(), clock:get()) then
							return "$nia.tone.success.ink"
						end
						return "$nia.tone.danger.ink"
					end,
					label = function(): string
						if online_now(d:get(), clock:get()) then
							return ui.t("settings.devices.online"):get()
						end
						return ui.t("settings.devices.offline"):get()
					end,
				},
				if d:peek().here then ds.Badge { ui.t("settings.devices.this_device"), size = "sm" } else nil,
			},
			truncate = true,
			control = ui.div { ref = trigger, menu },
		},
		lead = function(): Node
			return rename.lead(icon)
		end,
		editing = editing,
		value = new_name,
		name = ui.t("settings.devices.name_of", { name = d:peek().name }),
		can_save = function(): boolean
			return trimmed(new_name:get()) ~= ""
		end,
		on_save = function()
			save_rename(id)
			refocus()
		end,
		on_cancel = function()
			renaming:set("")
			refocus()
		end,
	}
end

-- What the list shows: the devices, or (none yet) whether they're on their
-- way, there's no engine to ask, or there are none.
local function list_kind(): string
	if #list:get() > 0 then
		return "devices"
	end
	local s = sessions.state:get()
	return if s == "offline" then "offline" elseif s == "ready" then "none" else "loading"
end

-- ── The relay's address ───────────────────────────────────────────────────
--
-- The relay this installation syncs through. Settings keeps it in the
-- engine's data dir (`relay-url`), where a launch from Finder finds it too,
-- so the address outlives the app and the engine reads the same one.
-- (`relay_url` itself is declared above, where the pairing messages use it.)
local relay_source = ui.state("settings_relay_source", "")
local relay_edit = ui.state("settings_relay_edit", "")
local relay_error = ui.state("settings_relay_error", "")
local relay_busy = ui.state("settings_relay_busy", false)
-- The dialog the address is changed in.
local relay_edit_open = ui.state("settings_relay_edit_open", false)
local relay_saved = ui.state("settings_relay_saved", false)
-- What the address answered when last asked: "relay", "no_relay", "offline"
-- (empty until the first answer).
local relay_reach = ui.state("settings_relay_reach", "")
local relay_checking = ui.state("settings_relay_checking", false)

local function relay_read()
	relay_checking:set(true)
	host.call("settings.relay.get", {}):after(function(answer: any)
		ui.batch(function()
			relay_checking:set(false)
			relay_url:set(answer.url or "")
			relay_source:set(answer.source or "")
			relay_reach:set(answer.reach or "")
		end)
	end, function()
		ui.batch(function()
			relay_checking:set(false)
			relay_reach:set("offline")
		end)
	end)
end

-- Whether an address is reached in the clear: plain http to another host.
-- Loopback stays on the machine, so it is not.
local function relay_is_plaintext(url: string): boolean
	local host = string.match(url, "^http://([^/?#]+)")
	if host == nil then
		return false
	end
	host = string.match(host, "@(.+)$") or host
	host = string.match(host, "^%[(.-)%]") or string.match(host, "^([^:]+)")
	if host == nil then
		return false
	end
	return host ~= "localhost"
		and host ~= "::1"
		and host ~= "0:0:0:0:0:0:0:1"
		and string.match(host, "^127%.") == nil
end

-- The address to change: the one in use, there to be rewritten.
local function relay_open_edit()
	relay_error:set("")
	relay_saved:set(false)
	relay_edit:set(relay_url:get())
	relay_edit_open:set(true)
end

local function relay_save()
	if relay_busy:get() then
		return
	end
	relay_busy:set(true)
	relay_error:set("")
	relay_saved:set(false)
	host.call("settings.relay.set", { url = relay_edit:peek() }):after(function(answer: any)
		ui.batch(function()
			relay_busy:set(false)
			relay_url:set(answer.url or relay_edit:peek())
			relay_source:set(answer.source or "file")
			relay_saved:set(true)
			-- (Kept: the dialog has done its work.)
			relay_edit_open:set(false)
		end)
		-- What is in use now, and whether it answers.
		relay_read()
	end, function(err: any)
		relay_busy:set(false)
		local word = if type(err) == "table" or type(err) == "userdata" then err.message else err
		word = tostring(word or "")
		-- The host says what is wrong in its own word, the page says it in
		-- the reader's.
		if word == "invalid" then
			word = ui.t("settings.relay.invalid"):get()
		elseif word == "unreachable" then
			word = ui.t("settings.relay.unreachable"):get()
		elseif word == "not_relay" then
			word = ui.t("settings.relay.not_relay"):get()
		end
		relay_error:set(if word ~= "" then word else ui.t("settings.relay.failed"):get())
	end)
end

-- The relay's state, as a mark: green when a relay answers there, red when
-- it does not. The words are said in the row's own line under the address
-- (the mark is only a picture).
local function relay_status_mark(): Node
	-- The mark and its ink, in one place: green when a relay answers there,
	-- red when it does not.
	local function mark(): (string, string)
		local reach = relay_reach:get()
		if relay_checking:get() then
			return "info-circle", "$text.secondary"
		elseif reach == "relay" then
			return "check-circle", "$nia.tone.success.ink"
		elseif reach == "no_relay" then
			return "danger-triangle", "$nia.tone.danger.ink"
		elseif reach == "offline" then
			return "close-circle", "$nia.tone.danger.ink"
		end
		return "info-circle", "$text.tertiary"
	end
	return ui.row {
		w = 28,
		h = 28,
		shrink = 0,
		items = "center",
		justify = "center",
		rounded = "$radius.lg",
		bg = "$nia.secondary.bg",
		color = function(): string
			local _, ink = mark()
			return ink
		end,
		ds.Icon {
			name = function(): string
				local glyph = mark()
				return glyph
			end,
			size = 16,
		},
	}
end

-- The section: the address in use, whether a relay answers there, and the
-- way to change it. (The address itself is changed in a dialog: the row
-- keeps the address and its state, and the two ways to act on it.)
function M.relay_section(): Node
	return ds.Settings.Section {
		title = ui.t("settings.relay.title"),
		description = ui.t("settings.relay.description"),
		ds.Settings.Group {
			-- Whether a relay answers there: a mark beside the address, and
			-- the words under it.
			ds.Settings.Row {
				lead = relay_status_mark(),
				label = ui.t("settings.relay.current"),
				description = function(): string
					return relay_url:get()
				end,
				detail = function(): string
					if relay_checking:get() then
						return ui.t("settings.relay.checking"):get()
					end
					local reach = relay_reach:get()
					if reach == "relay" then
						return ui.t("settings.relay.reach_ok"):get()
					elseif reach == "no_relay" then
						return ui.t("settings.relay.reach_no_relay"):get()
					elseif reach == "offline" then
						return ui.t("settings.relay.reach_offline"):get()
					end
					return ""
				end,
				truncate = true,
				control = ui.row {
					gap = "$space.2",
					items = "center",
					ds.Button {
						ui.t("settings.relay.recheck"),
						size = "sm",
						tone = "ghost",
						disabled = function(): boolean
							return relay_checking:get()
						end,
						on_click = relay_read,
					},
					ds.Button {
						ui.t("settings.relay.change"),
						size = "sm",
						tone = "secondary",
						on_click = relay_open_edit,
					},
				},
			},
		},
		-- (Where the address came from: the one in use is not always the one
		-- set here.)
		ui.show(function(): boolean
			local source = relay_source:get()
			return source == "env" or source == "default"
		end, ds.Hint {
			function(): string
				if relay_source:get() == "env" then
					return ui.t("settings.relay.from_env"):get()
				end
				return ui.t("settings.relay.from_default"):get()
			end,
		}),
		ui.show(function(): boolean
			return relay_saved:get()
		end, ds.Callout {
			tone = "success",
			title = ui.t("settings.relay.saved"),
			body = function(): string
				return ui.t("settings.relay.saved_detail"):get()
			end,
		}),
		-- The address is the deployment's own to choose, and a self-hosted
		-- relay is often plain http. It is used as it is; this says what that
		-- costs. The engine logs the same warning.
		ui.show(function(): boolean
			return relay_is_plaintext(relay_url:get())
		end, ds.Callout {
			tone = "warning",
			title = ui.t("settings.relay.plaintext"),
			body = function(): string
				return ui.t("settings.relay.plaintext_detail"):get()
			end,
		}),
	}
end

-- The devices' own section: the one list, and the two ways into the group
-- (this device's match code, and another device's).
local function devices_section(): Node
	return ds.Settings.Section {
		title = ui.t("settings.devices.yours.label"),
		description = function(): string
			-- (How this device stands with the group, said in a line under
			-- the list's own title.)
			if not pairing_shown:get() then
				return ""
			end
			local s = pairing:get() or {}
			if s.paired and s.groupId then
				return ui.t("settings.pairing.paired_as", { name = s.name or "", group = short_id(s.groupId) }):get()
			end
			return ui.t("settings.pairing.unpaired", { name = s.name or "" }):get()
		end,
		ui.presence(function(): string
			return list_kind()
		end, function(kind: string): Node
			if kind == "loading" then
				-- (Said, not only drawn: the bars are hidden from assistive
				-- technology.)
				return ui.column {
					w_full = true,
					label = ui.t("common.loading"),
					live = "polite",
					ds.Settings.Group {
						ds.SkeletonRow { trail = 28 },
						ds.SkeletonRow { title = 110, line = 180, trail = 28 },
					},
				}
			elseif kind == "offline" then
				return ds.Callout {
					tone = "danger",
					title = ui.t("settings.devices.offline_title") :: any,
					body = ui.t("settings.engine.offline") :: any,
				}
			elseif kind == "none" then
				return ds.EmptyState {
					icon = "laptop",
					title = ui.t("settings.devices.empty_title"),
					body = ui.t("settings.devices.empty_body"),
					size = "sm",
				}
			end
			return ds.Settings.Each(list, device_row, {
				key = function(r: Row): string
					return r.id
				end,
			})
		end, { w_full = true, enter = { opacity = { 0, 1 }, duration = 120 }, exit = { opacity = 0, duration = 60 }, mode = "wait" }),
		-- The two ways into the group from here: this device's match code,
		-- and another device's.
		ui.show(function(): boolean
			return pairing_shown:get()
		end, ui.column {
			w_full = true,
			gap = "$space.2",
			ui.row {
				w_full = true,
				gap = "$space.2",
				items = "center",
				-- (This device's code: the way another device joins this
				-- group.)
				ds.Button {
					ui.t("settings.pairing.view_code"),
					size = "lg",
					tone = "secondary",
					grow = 1,
					on_click = function()
						pairing_make_code()
						code_open:set(true)
					end,
				},
				-- (Another device's code: the way this device joins theirs.)
				ds.Button {
					ui.t("settings.pairing.link_device"),
					size = "lg",
					tone = "primary",
					grow = 1,
					on_click = function()
						pairing_join_error:set("")
						pairing_join:set("")
						join_open:set(true)
					end,
				},
			},
			-- (A device that joined a group which already had a key waits for
			-- a member to hand it over. The engine is the one that knows: it
			-- says so while the key is missing, and stops saying so the
			-- moment the key arrives. A join that agreed a key of its own
			-- has nothing to wait for, so nothing is shown then.)
			ui.show(function(): boolean
				local status = pairing:get() or {}
				return status.awaitingKey == true
			end, ds.Callout {
				tone = "info",
				title = ui.t("settings.pairing.waiting_label"),
				body = function(): string
					return ui.t("settings.pairing.waiting_hint"):get()
				end,
			}),
		}),
	}
end

function M.view(): Node
	clock = ui.use_state(os.time())
	ui.every(60000, function()
		clock:set(os.time())
		return true
	end)
	-- Pairing: a countdown while a code shows, and a periodic refresh (cheap
	-- once paired: the engine answers from local state, and only an unpaired
	-- device asks the relay).
	ui.every(1000, function()
		pairing_tick:set(os.time())
		local code = pairing_code_state:get()
		if code and (code.expiresAt or 0) <= os.time() then
			pairing_code_state:set(nil)
			-- (A code that ran out while it was shown: another one.)
			if code_open:get() then
				pairing_make_code()
			end
		end
		return true
	end)
	ui.every(3000, function()
		pairing_refresh()
		return true
	end)
	-- The relay's address, once when the page opens; and the pairing, which
	-- the page shows as soon as it knows whether this engine pairs at all.
	ui.on_mount(relay_read)
	ui.on_mount(pairing_refresh)
	return ui.column {
		w_full = true,
		items = "center",
		ds.Settings.Page {
			title = ui.t("settings.devices.title"),
			description = ui.t("settings.devices.description"),
			search.anchor("devices", devices_section()),
			-- The relay's address, last: it is the advanced one, and the
			-- page is about the devices.
			M.relay_section(),
		},
		-- The code to read out, and the one to type in.
		pairing_code.show {
			open = code_open,
			code = function(): string?
				return (pairing_code_state:get() or {}).code
			end,
			left = function(): string
				local code = pairing_code_state:get() or {}
				if not code.code then
					return ""
				end
				return ui.t("settings.pairing.code_left", { left = left(code.expiresAt) }):get()
			end,
			on_copy = function()
				local code = (pairing_code_state:get() or {}).code or ""
				ui.clipboard.write(code)
				toast.show { title = ui.t("settings.pairing.copied"):get(), body = code, tone = "success" }
			end,
		},
		pairing_code.join {
			open = join_open,
			value = pairing_join,
			busy = function(): boolean
				return pairing_busy:get()
			end,
			error = function(): string
				return pairing_join_error:get()
			end,
			on_join = pairing_join_code,
		},
		-- (The relay's address: typed here, checked and kept by the engine. A
		-- refused one says why here, with what was typed still in the field.)
		ds.Dialog {
			open = relay_edit_open,
			title = ui.t("settings.relay.change_title"),
			body = function(): string
				if relay_source:get() == "env" then
					return ui.t("settings.relay.from_env"):get()
				end
				return ui.t("settings.relay.change_body"):get()
			end,
			size = "sm",
			confirm = {
				label = ui.t("settings.relay.save"),
				keep_open = true,
				busy = function(): boolean
					return relay_busy:get()
				end,
				on_click = relay_save,
			},
			-- (One field with its label over it: the refused word sits under
			-- it where a field's error does, on a line already held for it,
			-- so the dialog keeps its height as the answer arrives.)
			ui.column {
				w_full = true,
				gap = "$space.3",
				ds.TextField {
					value = relay_edit,
					label = ui.t("settings.relay.address"),
					placeholder = "https://relay.example.com",
					w_full = true,
					disabled = function(): boolean
						return relay_busy:get()
					end,
					error = function(): string?
						local word = relay_error:get()
						if word == "" then
							return nil
						end
						return ui.t("settings.relay.failed"):get()
					end,
					on_commit = function(text: string)
						relay_edit:set(text)
					end,
				},
				-- (The host's own word under the page's, on a line held for
				-- it whether or not there is one: the refused answer does not
				-- move the dialog's buttons.)
				ui.row {
					w_full = true,
					min_h = "$font.line.sm",
					ui.text {
						function(): string
							local word = relay_error:get()
							local title = ui.t("settings.relay.failed"):get()
							return if word == "" or word == title then "" else word
						end,
						w_full = true,
						text_size = "$font.size.sm",
						line_height = "$font.line.sm",
						color = "$nia.tone.danger.ink",
						wrap = true,
						opacity = function(): number
							local word = relay_error:get()
							local title = ui.t("settings.relay.failed"):get()
							return if word == "" or word == title then 0 else 1
						end,
					},
				},
			},
		},
		ds.Dialog {
			open = removing_open,
			title = (function(): string
				return ui.t("settings.devices.remove_title", { name = removing_name:get() }):get()
			end) :: any,
			body = ui.t("settings.devices.remove_body"),
			tone = "danger",
			size = "sm",
			confirm = {
				label = ui.t("settings.devices.remove_confirm"),
				keep_open = true,
				busy = function(): boolean
					return removing_busy:get()
				end,
				on_click = remove,
			},
		},
		ds.Dialog {
			open = revoking_open,
			title = (function(): string
				return ui.t("settings.pairing.revoke_title", { name = revoking_name:get() }):get()
			end) :: any,
			body = ui.t("settings.pairing.revoke_body"),
			tone = "danger",
			size = "sm",
			confirm = {
				label = ui.t("settings.pairing.revoke_confirm"),
				keep_open = true,
				busy = function(): boolean
					return pairing_busy:get()
				end,
				on_click = function()
					local id = revoking:peek()
					if id ~= "" then
						pairing_revoke(id)
					end
				end,
			},
		},
	}
end

return M
