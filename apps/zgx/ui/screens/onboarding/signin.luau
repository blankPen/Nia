-- Setup's first screen: the way into a group, or on without one. Two ways,
-- either way round: show this device's eighteen-digit match code, or type
-- another device's. There is nobody to approve: the code is the permission.
-- Paired, the engine's session arrives and setup moves on.
--
-- While the intro hands over (`onboarding.arrived`, the host's, false), the
-- intro draws a copy of this screen over the window, and both must show the
-- same frame.

local ds = require("@ds")
local Onboarding = ds.Onboarding
local auth = require("@account/auth")

local M = {}

export type Props = {
	on_skip: (() -> ())?,
}

-- The words' column's measure.
local MEASURE = 300

-- Seconds left on a code or a claim, as a line ("9:42").
local function left(expires: number?, now: number): string
	if not expires then
		return ""
	end
	local remaining = math.max(0, expires - now)
	return string.format("%d:%02d", math.floor(remaining / 60), remaining % 60)
end

-- What a device that joined a group which already had a key says: the key
-- has to be handed over by a member.
local function waiting_line(join: auth.PairingJoin?, now: number): string
	if not join then
		return ""
	end
	return ui.t("onboarding.pairing.waiting", { left = left(join.expiresAt, now) }):get()
end

-- Pairing's screen: the way in for a paired-device installation
-- (`docs/plans/2026-12-02-device-pairing.md`).
local function pairing_screen(p: Props): Node
	local code = ui.use_state(nil :: auth.PairingCodeView?)
	local joined = ui.use_state(nil :: auth.PairingJoin?)
	local error = ui.use_state("")
	local busy = ui.use_state(false)
	local join = ui.use_state("")
	local now = ui.use_state(os.time())

	local function fail(word: string)
		ui.batch(function()
			busy:set(false)
			error:set(if word == "offline"
				then ui.t("onboarding.pairing.offline"):get()
				else ui.t("onboarding.pairing.failed"):get())
		end)
	end

	local function asking(): boolean
		return code:get() ~= nil or joined:get() ~= nil
	end

	local function refresh()
		-- `PairingStatus` is what collects the key another device delivered;
		-- the engine announces the group as soon as it adopts it, so setup
		-- moves on by itself.
		auth.pairing_status(function()
			now:set(os.time())
		end, function() end)
	end

	ui.every(2000, function()
		if auth.pairing:peek() then
			refresh()
		end
		return true
	end)

	local function make_code()
		if busy:get() then
			return
		end
		busy:set(true)
		auth.pairing_code(function(view)
			ui.batch(function()
				busy:set(false)
				code:set(view)
				error:set("")
				now:set(os.time())
			end)
			refresh()
		end, fail)
	end

	local function join_code()
		local text = string.gsub((join:get() :: string), "%s+", "")
		if text == "" or busy:get() then
			return
		end
		busy:set(true)
		auth.pairing_join(text, function(view)
			ui.batch(function()
				busy:set(false)
				join:set("")
				joined:set(view)
				error:set("")
				now:set(os.time())
			end)
			refresh()
		end, fail)
	end

	-- This device's own match code.
	local function code_line(): string
		return (code:get() or {}).code or ""
	end

	local function code_left(): string
		return left((code:get() or {}).expiresAt, now:get())
	end

	return Onboarding.Step {
		center = true,
		lead = ui.show(function(): boolean
			return asking()
		end, Onboarding.Quiet {
			label = ui.t("common.cancel") :: any,
			on_click = function()
				ui.batch(function()
					code:set(nil)
					joined:set(nil)
					error:set("")
				end)
			end,
		}),
		aside = Onboarding.Quiet { label = ui.t("onboarding.skip_for_now") :: any, on_click = p.on_skip },
		continue = {
			label = function()
				if busy:get() then
					return ui.t("onboarding.pairing.working"):get()
				end
				if code:get() ~= nil then
					return ui.t("onboarding.pairing.hide_code"):get()
				end
				return ui.t("onboarding.pairing.show"):get()
			end,
			disabled = busy,
			on_click = function()
				if code:get() ~= nil then
					code:set(nil)
				else
					make_code()
				end
			end,
		},
		ui.column {
			w_full = true,
			grow = 1,
			min_h = 0,
			items = "start",
			justify = "center",
			ui.column {
				gap = "$space.4",
				w = math.min(MEASURE + 120, 680 - 2 * (ui.theme.get("space.6") :: number)),
				ds.Text { ui.t("onboarding.pairing.title"), style = "display", heading = 1, wrap = true },
				ui.text {
					ui.t("onboarding.pairing.line"),
					text_size = "$font.size.lg",
					line_height = "$font.line.lg",
					color = "$text.secondary",
					wrap = true,
				},
				ui.show(function(): boolean
					return code:get() ~= nil
				end, ui.column {
					w_full = true,
					gap = "$space.2",
					-- Eighteen digits, read out or typed in: there is nothing
					-- to scan, so there is no picture either.
					ui.text {
						code_line,
						font = "$font.mono",
						text_size = "$font.size.xl",
						line_height = "$font.line.xl",
						color = "$text.primary",
						selectable = true,
					},
					ui.text {
						code_left,
						font = "$font.mono",
						text_size = "$font.size.xs",
						line_height = "$font.line.xs",
						color = "$text.tertiary",
					},
					ui.text {
						ui.t("onboarding.pairing.code_hint"),
						text_size = "$font.size.sm",
						line_height = "$font.line.sm",
						color = "$text.secondary",
						wrap = true,
					},
				}),
				ui.show(function(): boolean
					return joined:get() ~= nil
				end, ui.text {
					function(): string
						return waiting_line(joined:get(), now:get())
					end,
					text_size = "$font.size.md",
					line_height = "$font.line.md",
					color = "$text.secondary",
					wrap = true,
				}),
				ui.show(function(): boolean
					return joined:get() == nil and code:get() == nil
				end, ui.column {
					w_full = true,
					gap = "$space.2",
					ds.TextField {
						id = "pairing-join",
						value = join,
						name = ui.t("onboarding.pairing.enter"),
						placeholder = "000000 000000 000000",
						w_full = true,
						disabled = busy,
						on_commit = function(text: string)
							join:set(text)
						end,
					},
					ds.Button {
						ui.t("onboarding.pairing.pair"),
						size = "sm",
						tone = "primary",
						self = "start",
						disabled = busy,
						on_click = join_code,
					},
				}),
				ui.show(function(): boolean
					return error:get() ~= ""
				end, ui.text {
					function(): string
						return error:get()
					end,
					text_size = "$font.size.sm",
					line_height = "$font.line.sm",
					color = "$nia.tone.danger.ink",
					wrap = true,
				}),
			},
		},
	}
end

-- Kept as a component so it holds its own state as the account changes under
-- it (and a hot reload keeps it).
local Pairing = ui.component(function(p: Props): Node
	return pairing_screen(p)
end)

function M.screen(props: Props?): Node
	return Pairing(props or {})
end

return M
