-- Dialogs and sheets: panels that hold the window until they are answered.
-- Both are zgx's modal underneath, so focus is trapped in them (starting
-- on their first control) and goes back where it was as they close. Escape
-- and a click outside close them.
--
-- The modal's own panel is bare: it only places what stands in it, the
-- panel, a denser glass than a menu's (it sits over zgx's dim on the page,
-- not the platform's material). The whole panel moves as it opens and
-- closes, its glass with its content, and the modal stays until it has left.
--
-- A dialog asks one thing in the middle of the window: a title, a line
-- saying what it means, anything of the caller's, then its buttons at the
-- foot, the way on last. Its only marks are its words and its buttons: no
-- badge, no ×. A destructive one (`tone = "danger"`) says so with its red
-- confirm, the focus starting on Cancel so Enter can't take it by accident;
-- `confirm_text` makes the person type a word (the branch's name) first.
-- Enter belongs to the focused control. Plain, single-line fields may
-- submit an ordinary dialog when they have no action of their own.
--
--   Dialog { open = state, title = "Discard 3 changes?", body = "…",
--     tone = "danger", confirm = { label = "Discard", on_click = … } }
--
-- A sheet slides in from the window's end edge (or rises from its foot)
-- for longer work beside the page: a title, a body that scrolls, a foot.
-- With no foot to leave by, it has a × of its own.
--
--   Sheet { open = state, title = "New pull request", foot = …, …content }

local locale = require("@self/locale")
local motion = require("@self/motion")
local Button = require("@self/button")
local IconButton = require("@self/icon_button").IconButton
local Icon = require("@self/icon")
local TextField = require("@self/text_field")
local glass = require("@self/glass")
local material = require("@self/material")

local M = {}

-- (Its words may be messages, `ui.t`, drawn as they are.)
-- `keep_open`: the confirm leaves it open (the caller closes it once its
-- work is done); `busy`, while true, the confirm spins in its label's
-- place and takes no click (an install on its way).
-- `disabled`, while true, the confirm takes no click and no Enter (nothing
-- typed yet).
export type Action = { label: string | Message | () -> string, on_click: (() -> ())?, keep_open: boolean?, busy: (State<boolean> | () -> boolean)?, disabled: (State<boolean> | () -> boolean)? }
export type DialogProps = {
	open: State<boolean>,
	title: string | Message | () -> string,
	body: (string | Message | () -> string)?,
	tone: ("default" | "danger")?,
	-- A glyph over the title, for a dialog that wants one.
	icon: Icon.Name?,
	size: ("sm" | "md" | "lg")?,
	-- Its width, where a size's own doesn't fit (a list made wider than a
	-- line's measure).
	w: number?,
	-- How tall what's between the words and the buttons may stand at most,
	-- whatever the window leaves; past that it scrolls. (Titles, bodies and
	-- feet keep their own height.)
	max_h: number?,
	-- Where the scrolling content stands (points), for a caller that
	-- wants to control or follow it.
	scroll_offset: State<number>?,
	confirm: Action?,
	cancel: (string | Message | false)?,
	-- A third way out, set apart at the foot's start ("Skip these updates").
	aside: Action?,
	-- A word to type before the confirm will go.
	confirm_text: string?,
	-- Whether a click outside closes it (not for one that must be answered).
	dismissable: boolean?,
	-- Escape and backdrop only. A form can keep a draft on this path,
	-- while an explicit Cancel still discards it.
	on_dismiss: (() -> ())?,
	-- While true, nothing closes it — Cancel, Escape, a click outside — as
	-- what the confirm started can't be taken back (a key being checked
	-- and kept).
	hold: (() -> boolean)?,
	-- What stands in it built as it opens, after its children: choices
	-- made from the data as it is then (its focus starts on their first).
	build: (() -> Node)?,
	[number]: Child,
}

-- How the panel arrives and leaves (kubai-elastic-entrances): a dialog
-- comes from four points back and a little small about its centre, with a
-- touch of give, landing in about 200 ms; a sheet only slides in from the
-- window's edge, no give at all; either leaves quicker than it came,
-- easing in.
type Curve = { duration: number, ease: string }
local IN: Curve = { duration = 200, ease = motion.ENTER_FIRM }
local SHEET_IN: Curve = { duration = 240, ease = motion.ENTER_EASE }
-- How far a field's focus ring reaches past it: room kept round a dialog's
-- scrolling content so the ring shows whole.
local RING = 3
-- The room kept between a dialog and the window's top and foot, and the
-- least its scrolling content shows however short the window.
local MARGIN, MIN_ROOM = 24, 96

-- The panel's own padding (points): the room round its words, its fields
-- and its buttons. The foot's rule runs past it to the panel's edges.
local function panel_pad(): number
	return (ui.theme.get("space.5") :: number?) or 20
end

-- The window's height in points, followed (a large one where a host gives
-- none: a headless test lays a dialog out whole).
local function window_height(): number
	local window = (ui :: any).window
	local size = if type(window) == "table" or type(window) == "userdata" then window.size else nil
	local ok, v = pcall(function(): any
		return if size ~= nil then size:get() else nil
	end)
	return if ok and type(v) == "table" and type(v.height) == "number" and v.height > 0 then v.height else 10000
end
local OUT: Curve = { duration = motion.EXIT_MS, ease = "in(2)" }

-- The stage: the modal, kept up while the panel leaves. `phase` runs from 0
-- (gone) to 1 (here) and the caller's panel follows it; `panel` builds it,
-- and `w`, `h` and `placement` place it; `ref` is the bare panel's.
local function stage(props: { open: State<boolean>, label: Label, dismissable: boolean, on_dismiss: (() -> ())?, hold: (() -> boolean)?, w: any, h: any, placement: any, ref: any?, enter: Curve?, panel: (phase: State<number>) -> Node }): Node
	local open = props.open
	local enter = props.enter or IN
	local function blocked(): boolean
		return not open:get() or (props.hold ~= nil and props.hold())
	end
	-- (From where it stands: open across a hot reload, it doesn't arrive
	-- again.)
	local phase = ui.use_state(if open:peek() then 1 else 0)
	local shown = ui.use_state(open:peek())
	local moving: any = nil
	ui.effect(function()
		local want = open:get()
		local reduced = motion.reduced()
		if moving then
			moving:cancel()
			moving = nil
		end
		if reduced then
			phase:set(if want then 1 else 0)
			shown:set(want)
		elseif want then
			shown:set(true)
			local opening: TableParams = { value = 1, duration = enter.duration, ease = enter.ease }
			moving = anime.animate(phase, opening)
		elseif shown:peek() then
			local closing: TableParams = {
				value = 0,
				duration = OUT.duration,
				ease = OUT.ease,
				onComplete = function()
					if not open:peek() then
						shown:set(false)
					end
				end,
			}
			moving = anime.animate(phase, closing)
		end
	end)
	return ui.modal {
		open = function()
			return shown:get()
		end,
		on_close = function()
			-- (Held while its work is under way: Escape and a click outside
			-- wait for it.)
			if blocked() then
				return
			end
			if props.on_dismiss then
				props.on_dismiss()
			end
			open:set(false)
		end,
		label = props.label,
		w = props.w,
		h = props.h,
		placement = props.placement,
		p = 0,
		gap = 0,
		rounded = "$nia.dialog.radius",
		bg = "#00000000",
		border = 0,
		shadow = "$nia.dialog.stage",
		dismiss_on_backdrop = props.dismissable,
		build = function()
			return ui.column {
				ref = props.ref,
				-- Keep the modal shield up through exit. Its children must
				-- stop hearing presses as soon as the caller closes it.
				-- A held write leaves the focused input mounted and enabled
				-- so its selection is still there if the write fails.
				pointer_events = function() return not blocked() end,
				on_key = blocked,
				w_full = true,
				h_full = props.h ~= nil,
				props.panel(phase),
			}
		end,
	}
end

-- The panel: a dialog's glass, corner and shadow.
local function panel(props: ContainerProps): ContainerProps
	glass.style(props, "menu")
	props.bg = function()
		-- (As its glass above: solid where a popup can't blur, or what's behind shows
		-- through sharp.)
		return if material.menus_see_through() then "$nia.dialog.tint" else "$nia.dialog.solid"
	end
	props.rounded = "$nia.dialog.radius"
	props.shadow = "$nia.dialog.shadow"
	return props
end

-- What a dialog says, built fresh each time it opens (a typed confirmation
-- starts empty).
local DialogBody = ui.component(function(args: { props: DialogProps, close: () -> (), phase: State<number> }): Node
	local props, close, phase = args.props, args.close, args.phase
	local danger = props.tone == "danger"
	local typed = ui.use_state("")
	-- A working truth, whether it is given as a state or as a way of asking.
	local function working(given: (State<boolean> | () -> boolean)?): boolean
		if given == nil then
			return false
		end
		return if type(given) == "function" then given() == true else (given :: any):get() == true
	end
	local function ready(): boolean
		local confirm = props.confirm
		if confirm and working(confirm.disabled) then
			return false
		end
		return props.confirm_text == nil or typed:get() == props.confirm_text
	end
	-- The modal outlives open by the exit duration. Check the live state
	-- in the event, even for clicks already queued for this frame.
	local function blocked(): boolean
		return not props.open:peek() or (props.hold ~= nil and props.hold())
	end
	local dispatching = false
	local function run(action: Action?)
		if dispatching or not action or blocked() or working(action.disabled) or working(action.busy) then
			return
		end
		-- A synchronous handler may reopen the same dialog or fail validation.
		-- Claim this input frame before handing control to the caller.
		dispatching = true
		ui.after(0, function() dispatching = false end)
		if not action.keep_open then
			close()
		end
		if action.on_click then
			action.on_click()
		end
	end
	local function go()
		if ready() then
			run(props.confirm)
		end
	end
	ui.effect(function()
		if not props.open:get() then
			typed:set("")
		end
	end)
	local children: { any } = {}
	for _, c in ipairs(props :: any) do
		table.insert(children, c)
	end
	if props.build then
		table.insert(children, props.build())
	end
	local has_field = #children > 0 or props.confirm_text ~= nil
	-- Its words, its buttons and what's between them, measured as they lay
	-- out: what's between them as tall as it is, up to the room the window
	-- leaves, scrolling past that.
	local head_h = ui.use_state(64)
	local foot_h = ui.use_state(36)
	local content_h = ui.use_state(0)
	local function measured(state: State<number>): (size: { w: number, h: number }) -> ()
		return function(size: { w: number, h: number })
			if math.abs(state:peek() - size.h) > 0.5 then
				state:set(size.h)
			end
		end
	end
	local function room(): number
		return math.max(MIN_ROOM, window_height() - 2 * MARGIN - 4 * panel_pad() - head_h:get() - foot_h:get())
	end
	local function content_height(): number?
		local h = content_h:get()
		-- (Unmeasured yet: as tall as it is. `max_h` caps the room it takes
		-- even in a tall window, so a long form scrolls within it.)
		local cap = if type(props.max_h) == "number" then props.max_h else math.huge
		return if h > 0 then math.min(h, room(), cap) else nil
	end
	return ui.column(panel {
		w_full = true,
		-- (Its words and its buttons keep their height; what's between them
		-- gives way and scrolls in a window too short for all of it.)
		min_h = 0,
		p = "$space.5",
		-- (Its words, its fields and its buttons: 16 between each part.)
		gap = "$space.4",
		-- (The fade finishes in the first half of the move, so it is solid
		-- while its scale and rise settle — and the phase's slight
		-- overshoot reads only in those.)
		opacity = function()
			return math.min(1, phase:get() * 2.2)
		end,
		scale = function()
			return 0.94 + 0.06 * phase:get()
		end,
		y = function()
			return 8 * (1 - phase:get())
		end,
		provide = { dialog_submit = if not danger and props.confirm then go else false },
		ui.column {
			on_resize = measured(head_h),
			gap = "$nia.space.tight",
			shrink = 0,
			if props.icon
				then ui.div { pb = "$nia.space.tight", color = "$text.secondary", Icon { name = props.icon, size = 20 } }
				else nil,
			ui.text { props.title, heading = 2, text_size = "$font.size.lg", line_height = "$font.line.lg", weight = "$font.weight.semibold", color = "$text.primary", wrap = true },
			if props.body
				then ui.text { props.body, text_size = "$font.size.md", line_height = 20, color = "$text.secondary", wrap = true }
				else nil,
		},
		-- What it asks, scrolling when the window is too short for it all.
		-- (Inset by a focus ring's reach inside the scroll, and drawn back out
		-- by as much, so a field's ring isn't clipped and the fields stay
		-- where they were.)
		if #children > 0
			then ui.scroll {
				w_full = true,
				-- (As tall as what's in it, up to what the window leaves once
				-- its words, its buttons and its margins are placed.)
				h = content_height,
				offset = props.scroll_offset,
				m = ui.raw(-RING, "a focus ring's reach, given back"),
				fade = { 12, 12 },
				fade_overflow = true,
				ui.column {
					w_full = true,
					p = ui.raw(RING, "a focus ring's reach"),
					gap = "$space.3",
					on_resize = measured(content_h),
					table.unpack(children),
				},
			}
			else nil,
		if props.confirm_text
			then ui.column {
				gap = "$space.2",
				ui.rich {
					text_size = "$font.size.md",
					line_height = 20,
					color = "$text.secondary",
					ui.span { locale.t("ds.dialog.type_confirm.before") },
					ui.span { props.confirm_text, font = "$font.mono", color = "$text.primary" },
					ui.span { locale.t("ds.dialog.type_confirm.after") },
				},
				TextField {
					value = typed,
					name = locale.t("ds.dialog.type_confirm.name", { word = props.confirm_text }),
					w_full = true,
					autofocus = true,
					-- Enter confirms; leaving the field never does (an input's
					-- commit also fires on leaving it changed: typed, then
					-- Cancel, must not delete anything).
					on_key = function(e: any): boolean?
						if e.key == "Enter" and not (e.shift or e.cmd or e.alt or e.ctrl or e.meta or e["repeat"]) then
							go()
							return true
						end
						return nil
					end,
				},
			}
			else nil,
		-- (Its buttons: on a rule that runs edge to edge across the panel,
		-- as a sheet's foot does. The rule separates what is asked from
		-- the ways to answer it; the panel's own bottom padding is given
		-- back by the negative margin so the foot sits on its edge.)
		if props.aside or props.cancel ~= false or props.confirm
			then ui.row {
			on_resize = measured(foot_h),
			gap = "$space.2",
			justify = "end",
			items = "center",
			shrink = 0,
			mx = ui.raw(-panel_pad(), "the foot's rule, edge to edge"),
			mb = ui.raw(-panel_pad(), "the foot's padding to the panel's edge"),
			px = "$space.5",
			pt = "$space.4",
			pb = "$space.4",
			border_sides = { 1, 0, 0, 0 },
			border_color = "$border.subtle",
			if props.aside
				then ui.div {
					grow = 1,
					min_w = 0,
					Button {
						props.aside.label,
						tone = "ghost",
						busy = props.aside.busy,
						disabled = function()
							return (props.hold ~= nil and props.hold()) or working((props.aside :: Action).disabled)
						end,
						on_click = function()
							run(props.aside)
						end,
					},
				}
				else nil,
			if props.cancel ~= false
				then Button {
					(props.cancel or locale.t("common.cancel")) :: any,
					tone = "secondary",
					disabled = function(): boolean
						return props.hold ~= nil and props.hold()
					end,
					on_click = function()
						if not blocked() then
							close()
						end
					end,
				}
				else nil,
			if props.confirm
				then Button {
					props.confirm.label,
					tone = if danger then "danger" else "primary",
					busy = props.confirm.busy,
					disabled = function()
						return not ready()
					end,
					-- Nothing to type in: the way on has the focus, but for a
					-- danger's, where that is Cancel, the first control.
					on_mount = if has_field or danger
						then nil
						else function(el: Element)
							ui.after(0, function()
								if props.open:peek() then
									el:focus()
								end
							end)
						end,
					on_click = go,
				}
				else nil,
		}
			else nil,
	})
end)

M.Dialog = ui.component(function(props: DialogProps): Node
	local open = props.open
	local function close()
		open:set(false)
	end
	return stage {
		open = open,
		label = props.title,
		dismissable = props.dismissable ~= false,
		hold = props.hold,
		on_dismiss = props.on_dismiss,
		w = props.w or `$nia.dialog.{props.size or "sm"}`,
		panel = function(phase: State<number>): Node
			return DialogBody { props = props, close = close, phase = phase }
		end,
	}
end)

export type SheetProps = {
	open: State<boolean>,
	title: string | Message | () -> string,
	description: (string | Message | () -> string)?,
	side: ("end" | "bottom")?,
	-- Its width (end) or height (bottom).
	size: number?,
	-- What sits at its foot, over a hairline (its buttons).
	foot: Node?,
	[number]: Child,
}

-- A sheet's way across: its own size, and the gap to the window's edge.
local EDGE = 8

M.Sheet = ui.component(function(props: SheetProps): Node
	local open = props.open
	local bottom = props.side == "bottom"
	local children: { any } = {}
	for _, c in ipairs(props :: any) do
		table.insert(children, c)
	end
	local width = props.size or (ui.theme.get("nia.dialog.sheet") :: number)
	-- Tall as the window: zgx's modal has no height to take a percentage
	-- of, but its foot sits `EDGE` off the window's, wherever its top is, so
	-- where that foot lies says how tall the window is.
	local box = ui.ref()
	local foot = ui.use_state(nil :: number?)
	if not bottom then
		ui.effect(function()
			foot:get()
			if box:get() and (box.height or 0) > 0 then
				-- A beat on, its top having settled with its height (and
				-- again while that moves it).
				ui.after(32, function()
					local el = box:peek()
					if el then
						foot:set((el.y or 0) + (box.height or 0))
					end
				end)
			end
		end)
	end
	local function height(): number?
		if bottom then
			return props.size or 360
		end
		local at = foot:get()
		return if at then at - EDGE else nil
	end
	local function travel(): number
		return if bottom then (height() or 0) + EDGE else width + EDGE
	end
	return stage {
		open = open,
		label = props.title,
		dismissable = true,
		w = if bottom then "$nia.dialog.lg" else width,
		h = height,
		ref = box,
		placement = { x = if bottom then "center" else "end", y = "end", inset = EDGE },
		enter = SHEET_IN,
		panel = function(phase: State<number>): Node
			-- (Moved by a box round it: the panel clips its corners, and what
			-- moves inside a clip reads as overflowing it.)
			return ui.column {
				w_full = true,
				h_full = true,
				x = function()
					return if bottom then 0 else travel() * (1 - phase:get())
				end,
				y = function()
					return if bottom then travel() * (1 - phase:get()) else 0
				end,
				ui.column(panel {
				w_full = true,
				h_full = true,
				p = 0,
				gap = 0,
				overflow = "hidden",
				ui.row {
					px = "$space.5",
					pt = "$space.5",
					pb = "$space.4",
					gap = "$space.3",
					items = "start",
					shrink = 0,
					ui.column {
						grow = 1,
						min_w = 0,
						gap = "$nia.space.tight",
						ui.text { props.title, heading = 2, text_size = "$font.size.lg", line_height = "$font.line.lg", weight = "$font.weight.semibold", color = "$text.primary" },
						if props.description
							then ui.text { props.description, text_size = "$font.size.md", line_height = 20, color = "$text.secondary", wrap = true }
							else nil,
					},
					if props.foot
						then nil
						else ui.div {
							mt = ui.raw(-2, "centres the × on the title's line"),
							mr = ui.raw(-4, "the ×'s glyph on the sheet's padding edge"),
							IconButton {
								icon = "close",
								label = locale.t("common.close"),
								tooltip = false,
								on_click = function()
									open:set(false)
								end,
							},
						},
				},
				ui.scroll {
					grow = 1,
					min_h = 0,
					w_full = true,
					fade = { 12, 12 },
					fade_overflow = true,
					-- The inset on a column inside: a scroll clips inside its
					-- own padding, and its fades would fall short of its edges.
					ui.column { w_full = true, px = "$space.5", pb = "$space.5", gap = "$space.4", table.unpack(children) },
				},
				if props.foot
					then ui.row {
						shrink = 0,
						px = "$space.5",
						py = "$space.4",
						gap = "$space.2",
						justify = "end",
						items = "center",
						border_sides = { 1, 0, 0, 0 },
						border_color = "$border.subtle",
						props.foot,
					}
					else nil,
				}),
			}
		end,
	}
end)

return M
