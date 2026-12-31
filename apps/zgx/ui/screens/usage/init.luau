-- The usage page (screens/usage): this device's token usage as its local
-- ledger keeps it — the lifetime, peak day and streaks at the top, the
-- last year's activity as a heatmap (by day, rolling week or cumulative),
-- and the Usage breakdown by agent and by model (last 7 days, 30 days or
-- all time). Where the numbers come from: @account/usage (`usage_stats`,
-- read from the engine's local ledger; nothing here talks to a relay), and
-- @app/screens/usage/model for the tallies drawn here.

local ds = require("@ds")
local Stat = require("@ds/stat")
local auth = require("@account/auth")
local usage = require("@account/usage")
local model = require("@app/screens/usage/model")

local M = {}

-- The heatmap's cells: a 10-point square with 2 between, so the 53 weeks
-- (634 points) sit inside the page's measure with its padding.
local CELL = 10
local GAP = 2
local WEEKS = 53
-- A level's opacity of the heatmap's colour (index 1..4).
local LEVELS = { 0.28, 0.45, 0.68, 0.95 }
-- The rows a model list shows before "Show all".
local MODEL_ROWS = 5

-- The halo behind the avatar: a grid of rounded dots that thins out and
-- fades with distance from its centre, the pixel-dissolve of the reference
-- design. Its dots are laid out once: same shape every time the page draws.
local HALO_DOT = 12
local HALO_PITCH = 17
local HALO_COLS = 21
local HALO_ROWS = 7
local HALO_W = HALO_COLS * HALO_PITCH - (HALO_PITCH - HALO_DOT)
local HALO_H = HALO_ROWS * HALO_PITCH - (HALO_PITCH - HALO_DOT)
-- The avatar's centre from the page's top: the scroll's pt ($space.6) plus
-- half the avatar (64).
local HALO_CENTER_Y = 64
local HALO_TOP = HALO_CENTER_Y - HALO_H / 2
-- The glow's box: from the page's top down past the halo, and where the
-- avatar's centre sits in it (fractions of the box, as `radial` reads).
local GLOW_H = 520
local GLOW_CENTER_Y = HALO_CENTER_Y / GLOW_H

type HaloDot = { x: number, y: number, alpha: number }
local HALO: { HaloDot } = {}
do
	local cx = (HALO_COLS - 1) / 2
	local cy = (HALO_ROWS - 1) / 2
	for row = 0, HALO_ROWS - 1 do
		for col = 0, HALO_COLS - 1 do
			local dx = (col - cx) / (HALO_COLS / 2 + 0.5)
			local dy = (row - cy) / (HALO_ROWS / 2 + 0.5)
			local d = math.sqrt(dx * dx + dy * dy)
			-- A deterministic speckle: breaks the ellipse's edge into pixels
			-- and lets a few holes into its middle, as a dithered fade does.
			local speckle = ((col * 73 + row * 151 + col * row * 7) % 23) / 23
			if d + (speckle - 0.5) * 0.45 < 1 then
				local fade = math.max(0, 1 - d)
				local alpha = math.min(0.4, 0.06 + 0.36 * fade ^ 0.65)
				table.insert(HALO, { x = col * HALO_PITCH, y = row * HALO_PITCH, alpha = alpha })
			end
		end
	end
end

local function stats_key(s: usage.Stats?): string
	if not s then
		return ""
	end
	return table.concat({
		tostring(s.lifetimeTokens or 0),
		tostring(s.peakDayTokens or 0),
		tostring(s.activeDays or 0),
		tostring(s.longestStreak or 0),
		tostring(s.currentStreak or 0),
		tostring(#(s.records or {})),
		tostring(#(s.days or {})),
	}, ":")
end

-- The person at the top: this device's name, as the sidebar's foot says
-- it (signed out, the workspace's "Local"; nothing while restoring).
local function who(): { name: string, seed: string }
	local u = auth.user:get()
	if u then
		local trimmed = if u.name then (u.name :: string):match("^%s*(.-)%s*$") else nil
		local fallback = ui.t("shell.sidebar.you"):get()
		return {
			name = if trimmed and trimmed ~= "" then trimmed else fallback,
			seed = u.id or "local",
		}
	end
	if auth.state:get() == "restoring" then
		return { name = "", seed = "local" }
	end
	return { name = ui.t("shell.sidebar.local"):get(), seed = "local" }
end

-- The five figures across the top.
local function metrics(s: usage.Stats): Node
	local function card(value: string, label: string): Node
		return ui.column {
			grow = 1,
			min_w = 0,
			gap = "$nia.space.hair",
			px = "$space.3",
			py = "$space.3",
			rounded = "$radius.lg",
			bg = "$surface.raised",
			border = 1,
			border_color = "$border.subtle",
			Stat {
				value = value,
				label = label,
				size = "$font.size.xl",
				line = "$font.line.xl",
			},
		}
	end
	local row = {
		card(model.format_compact(s.lifetimeTokens), ui.t("usage.metrics.lifetime"):get()),
		card(model.format_compact(s.peakDayTokens), ui.t("usage.metrics.peak_day"):get()),
		card(model.days_value(s.activeDays), ui.t("usage.metrics.active_days"):get()),
		card(model.days_value(s.longestStreak), ui.t("usage.metrics.longest_streak"):get()),
		card(model.days_value(s.currentStreak), ui.t("usage.metrics.current_streak"):get()),
	}
	return ui.row {
		id = "usage-metrics",
		w_full = true,
		gap = "$space.2",
		items = "stretch",
		table.unpack(row),
	}
end

-- The activity heatmap, drawn from `model.activity`.
local function heatmap(a: model.Activity): Node
	-- The month's short name over the column holding its first day.
	local labels: { Node } = {}
	for _, m in a.months do
		table.insert(labels, ui.div {
			absolute = true,
			left = m.col * (CELL + GAP),
			top = 0,
			ui.text {
				ui.t("time.month_short", { m = m.month }):get(),
				literal = true,
				text_size = "$font.size.xs",
				line_height = "$font.line.xs",
				color = "$text.tertiary",
			},
		})
	end

	local columns: { Node } = {}
	for c = 1, WEEKS do
		local cells: { Node } = {}
		for r = 1, 7 do
			local cell = a.columns[c] and a.columns[c][r]
			local level = if cell and not cell.blank then cell.level else 0
			local painted = level > 0
			table.insert(cells, ui.div {
				w = CELL,
				h = CELL,
				shrink = 0,
				rounded = ui.raw(2, "a heatmap cell's corner"),
				bg = if painted then "$palette.pink.500" else "$nia.secondary.bg",
				opacity = if painted then (LEVELS[level] or 1) else 1,
			})
		end
		table.insert(columns, ui.column {
			gap = ui.raw(GAP, "a heatmap's cell gap"),
			table.unpack(cells),
		})
	end

	return ui.column {
		id = "usage-heatmap",
		w_full = true,
		gap = "$space.2",
		ui.div {
			w_full = true,
			h = ui.raw(14, "a month label's line"),
			table.unpack(labels),
		},
		ui.row {
			gap = ui.raw(GAP, "a heatmap's cell gap"),
			items = "start",
			table.unpack(columns),
		},
		ui.text {
			ui.t("usage.activity.last_year", { n = model.format_compact(a.total) }):get(),
			literal = true,
			text_size = "$font.size.sm",
			line_height = "$font.line.sm",
			color = "$text.tertiary",
		},
	}
end

-- A breakdown's proportional bar: one segment per item, its width its share.
local function share_bar(bd: model.Breakdown): Node
	if #bd.items == 0 then
		return ui.div { w_full = true, h = 6, rounded = "$radius.full", bg = "$surface.sunken" }
	end
	local segments: { Node } = {}
	for i, item in bd.items do
		table.insert(segments, ui.div {
			grow = math.max(item.share, 0.0001),
			min_w = ui.raw(2, "a sliver stays visible"),
			h = 6,
			bg = model.color_at(i),
		})
	end
	return ui.row {
		w_full = true,
		h = 6,
		gap = "$nia.space.hair",
		rounded = "$radius.full",
		overflow = "hidden",
		table.unpack(segments),
	}
end

-- One row of a breakdown: the agent's or model's mark, its name, its tokens
-- and its share of the total.
local function entry_row(kind: string, item: model.Item, index: number): Node
	local label = if kind == "agent" then model.agent_name(item.name) else item.name
	local lead: Node
	if kind == "agent" then
		lead = ds.AgentMark {
			label = label,
			mark = model.agent_mark(item.name),
			seed = item.name,
			size = 16,
			bare = true,
		}
	else
		local mark = model.model_mark(item.name)
		if mark then
			lead = ds.Mark { name = mark, size = 16, bare = true }
		else
			lead = ui.row {
				w = 16,
				h = 16,
				shrink = 0,
				items = "center",
				justify = "center",
				ui.div { w = 8, h = 8, rounded = "$radius.full", bg = model.color_at(index) },
			}
		end
	end
	return ui.row {
		w_full = true,
		items = "center",
		gap = "$space.2",
		min_h = ui.raw(22, "a breakdown row's height"),
		lead,
		ui.text {
			label,
			literal = true,
			truncate = true,
			grow = 1,
			min_w = 0,
			text_size = "$font.size.sm",
			line_height = "$font.line.sm",
			color = "$text.primary",
		},
		ui.text {
			model.format_compact(item.tokens),
			literal = true,
			tabular = true,
			text_size = "$font.size.sm",
			line_height = "$font.line.sm",
			color = "$text.secondary",
		},
		ui.text {
			item.percent,
			literal = true,
			tabular = true,
			w = 36,
			align = "end",
			text_size = "$font.size.sm",
			line_height = "$font.line.sm",
			color = "$text.tertiary",
		},
	}
end

local function block_title(text: string): Node
	return ui.text {
		text,
		literal = true,
		text_size = "$font.size.sm",
		line_height = "$font.line.sm",
		weight = "$font.weight.medium",
		color = "$text.secondary",
	}
end

local function breakdown_column(kind: string, title: string, bd: model.Breakdown, trailing: Node?): { Node }
	local children: { Node } = {
		block_title(title),
		share_bar(bd),
	}
	if #bd.items == 0 then
		table.insert(children, ui.text {
			ui.t("usage.no_range"):get(),
			text_size = "$font.size.sm",
			line_height = "$font.line.sm",
			color = "$text.tertiary",
		})
	else
		for i, item in bd.items do
			table.insert(children, entry_row(kind, item, i))
		end
	end
	if trailing then
		table.insert(children, trailing)
	end
	return children
end

-- The halo's dots, as nodes in one box centred behind the avatar.
local function halo(): Node
	local dark = string.find(ui.theme.kind(), "dark", 1, true) ~= nil
	-- (On the light theme's canvas the same pink reads stronger, so the dots
	-- sit back a little.)
	local strength = if dark then 1 else 0.55
	local dots: { Node } = {}
	for _, dot in HALO do
		table.insert(dots, ui.div {
			absolute = true,
			left = dot.x,
			top = dot.y,
			w = HALO_DOT,
			h = HALO_DOT,
			rounded = ui.raw(3, "a halo dot's corner"),
			bg = "$palette.pink.500",
			opacity = ui.raw(dot.alpha * strength, "a halo dot fades with its distance from the avatar"),
		})
	end
	return ui.div {
		id = "usage-halo",
		relative = true,
		w = HALO_W,
		h = HALO_H,
		aria_hidden = true,
		table.unpack(dots),
	}
end

-- The page's ground: the near-black canvas with a soft pink glow behind the
-- avatar and the dot halo dissolving around it (the reference design). In
-- the light theme the canvas stays the theme's light ground, the glow only
-- a blush and the dots the same pink at their own low strengths.
local function backdrop(): (Node, string)
	local dark = string.find(ui.theme.kind(), "dark", 1, true) ~= nil
	local canvas = if dark then "#020202" else "#fbfbfd"
	local glow_in = if dark then "#d6629e0a" else "#d6629e1f"
	local glow_mid = if dark then "#d6629e03" else "#d6629e0a"
	local glow_out = "#d6629e00"
	return ui.column {
		id = "usage-backdrop",
		absolute = true,
		relative = true,
		top = 0,
		left = 0,
		right = 0,
		bottom = 0,
		overflow = "hidden",
		pointer_events = "none",
		aria_hidden = true,
		bg = ui.raw(canvas, "the usage page's own canvas, a near-black ground for the halo, independent of the pane's grey"),
		ui.div {
			id = "usage-glow",
			absolute = true,
			top = 0,
			left = 0,
			right = 0,
			h = ui.raw(GLOW_H, "how far below the avatar the glow reaches"),
			radial = {
				center = { 0.5, GLOW_CENTER_Y },
				radius = 0.72,
				stops = {
					{ 0, glow_in },
					{ 0.5, glow_mid },
					{ 1, glow_out },
				},
			},
		},
		ui.row {
			absolute = true,
			top = ui.raw(HALO_TOP, "centres the halo on the avatar"),
			left = 0,
			right = 0,
			justify = "center",
			halo(),
		},
	}, canvas
end

-- ── The page's skeleton: loading and no data keep every block in place ────

local function pulse(animate: boolean): any
	if animate then
		return ui.loop { from = 0.45, to = 1, duration = 900, yoyo = true, ease = "inOut(2)", fps = 30 }
	end
	return ui.raw(0.55, "a resting placeholder, dimmer than a live figure")
end

local function placeholder(w: any, h: number?, animate: boolean): Node
	return ui.div {
		w = w,
		h = h or 10,
		shrink = 0,
		rounded = "$radius.sm",
		bg = "$nia.secondary.hover",
		opacity = pulse(animate),
		aria_hidden = true,
	}
end

local function metrics_skeleton(animate: boolean): Node
	local function card(value_w: number, label_w: number): Node
		return ui.column {
			grow = 1,
			min_w = 0,
			gap = "$nia.space.hair",
			px = "$space.3",
			py = "$space.3",
			rounded = "$radius.lg",
			bg = "$surface.raised",
			border = 1,
			border_color = "$border.subtle",
			placeholder(value_w, 20, animate),
			placeholder(label_w, 9, animate),
		}
	end
	return ui.row {
		id = "usage-metrics",
		w_full = true,
		gap = "$space.2",
		items = "stretch",
		card(72, 88),
		card(56, 64),
		card(64, 84),
		card(64, 96),
		card(64, 96),
	}
end

local function heatmap_skeleton(animate: boolean): Node
	local columns: { Node } = {}
	for _ = 1, WEEKS do
		local cells: { Node } = {}
		for _ = 1, 7 do
			table.insert(cells, ui.div {
				w = CELL,
				h = CELL,
				shrink = 0,
				rounded = ui.raw(2, "a heatmap cell's corner"),
				bg = "$nia.secondary.hover",
			})
		end
		table.insert(columns, ui.column {
			gap = ui.raw(GAP, "a heatmap's cell gap"),
			table.unpack(cells),
		})
	end
	local labels: { Node } = {}
	for i = 1, 9 do
		table.insert(labels, placeholder(20 + (i % 3) * 4, 9, animate))
	end
	return ui.column {
		id = "usage-heatmap",
		w_full = true,
		gap = "$space.2",
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.5",
			table.unpack(labels),
		},
		ui.row {
			gap = ui.raw(GAP, "a heatmap's cell gap"),
			items = "start",
			opacity = pulse(animate),
			aria_hidden = true,
			table.unpack(columns),
		},
		placeholder(160, 10, animate),
	}
end

local function entry_skeleton(index: number, animate: boolean): Node
	return ui.row {
		w_full = true,
		items = "center",
		gap = "$space.2",
		min_h = ui.raw(22, "a breakdown row's height"),
		ui.div {
			w = 16,
			h = 16,
			shrink = 0,
			rounded = ui.raw(5, "a breakdown mark's tile"),
			bg = "$nia.secondary.hover",
			opacity = pulse(animate),
			aria_hidden = true,
		},
		placeholder(64 + (index * 29) % 56, 10, animate),
		ui.div { grow = 1 },
		placeholder(36, 10, animate),
		placeholder(26, 10, animate),
	}
end

local function list_skeleton(id: string, title: string, rows: number, animate: boolean): Node
	local children: { Node } = {
		block_title(title),
		ui.div {
			w_full = true,
			h = 6,
			shrink = 0,
			rounded = "$radius.full",
			bg = "$nia.secondary.hover",
			opacity = pulse(animate),
			aria_hidden = true,
		},
	}
	for i = 1, rows do
		table.insert(children, entry_skeleton(i, animate))
	end
	return ui.column {
		id = id,
		grow = 1,
		min_w = 0,
		gap = "$space.2",
		table.unpack(children),
	}
end

local function heading_skeleton(title: string, pill_w: number, animate: boolean): Node
	return ui.row {
		w_full = true,
		items = "center",
		gap = "$space.3",
		ds.Text { title, style = "heading", grow = 1 },
		ui.div {
			w = pill_w,
			h = 28,
			shrink = 0,
			rounded = "$radius.lg",
			bg = "$surface.raised",
			opacity = pulse(animate),
			aria_hidden = true,
		},
	}
end

-- The whole page's shape with placeholders where the numbers go: the five
-- figures, the activity heatmap and the Agents / Models breakdown. Loading
-- breathes (`animate`); the empty page holds still under its message.
local function skeleton_page(animate: boolean): Node
	return ui.column {
		id = "usage-skeleton",
		w_full = true,
		gap = "$space.5",
		metrics_skeleton(animate),
		ui.column {
			id = "usage-body",
			w_full = true,
			gap = "$space.6",
			ui.column {
				id = "usage-activity",
				w_full = true,
				gap = "$space.3",
				heading_skeleton(ui.t("usage.activity.title"):get(), 168, animate),
				heatmap_skeleton(animate),
			},
			ui.column {
				id = "usage-breakdown",
				w_full = true,
				gap = "$space.3",
				heading_skeleton(ui.t("usage.breakdown.title"):get(), 192, animate),
				ui.row {
					w_full = true,
					gap = "$space.6",
					items = "start",
					list_skeleton("usage-agents-list", ui.t("usage.breakdown.agents"):get(), 4, animate),
					list_skeleton("usage-models-list", ui.t("usage.breakdown.models"):get(), 5, animate),
				},
			},
		},
	}
end

local function loading_page(): Node
	return ui.column {
		id = "usage-loading",
		w_full = true,
		gap = "$space.5",
		ui.row {
			w_full = true,
			items = "center",
			justify = "center",
			gap = "$space.2",
			ui.div {
				w = 8,
				h = 8,
				shrink = 0,
				rounded = "$radius.full",
				bg = "$palette.pink.500",
				opacity = ui.loop { from = 0.3, to = 1, duration = 700, yoyo = true, ease = "inOut(2)", fps = 30 },
			},
			ds.Text { ui.t("usage.loading"):get(), tone = "secondary" },
		},
		skeleton_page(true),
	}
end

local function empty_page(): Node
	return ui.column {
		id = "usage-empty",
		w_full = true,
		gap = "$space.5",
		ds.EmptyState {
			icon = "widget",
			title = ui.t("usage.empty.title") :: any,
			body = ui.t("usage.empty.body") :: any,
			size = "sm",
			fill = false,
		},
		skeleton_page(false),
	}
end

function M.view(): Node
	local stats = usage.stats
	local mode = ui.state("usage_activity_mode", "daily")
	local range = ui.state("usage_range", "all")
	local show_all = ui.state("usage_models_all", false)

	local person = who()

	local function phase(): string
		local state = usage.state:get()
		if state == "error" then
			return "error"
		end
		if state == "loading" then
			return "loading"
		end
		local s = stats:get()
		if not s then
			return "loading"
		end
		if (s.lifetimeTokens or 0) <= 0 and #(s.records or {}) == 0 and #(s.days or {}) == 0 then
			return "empty"
		end
		return "ready|" .. stats_key(s)
	end

	local function ready_page(s: usage.Stats): Node
		local body = ui.column {
			id = "usage-body",
			w_full = true,
			gap = "$space.6",
			-- Activity: the title and its three ways of totaling, over the
			-- heatmap and the year's tokens.
			ui.column {
				id = "usage-activity",
				w_full = true,
				gap = "$space.3",
				ui.row {
					w_full = true,
					items = "center",
					gap = "$space.3",
					ds.Text {
						ui.t("usage.activity.title"):get(),
						style = "heading",
						grow = 1,
					},
					ds.Segmented {
						value = mode,
						label = ui.t("usage.activity.title") :: any,
						options = {
							{ value = "daily", label = ui.t("usage.activity.daily"):get() },
							{ value = "weekly", label = ui.t("usage.activity.weekly"):get() },
							{ value = "cumulative", label = ui.t("usage.activity.cumulative"):get() },
						},
					},
				},
				ui.presence(function(): string
					return mode:get() .. "|" .. stats_key(stats:get())
				end, function(_: string): Node
					local a = model.activity(stats:get() or s, mode:get())
					return heatmap(a)
				end),
			},
			-- Usage: by agent and by model, over 7 days, 30 days or all time.
			ui.column {
				id = "usage-breakdown",
				w_full = true,
				gap = "$space.3",
				ui.row {
					w_full = true,
					items = "center",
					gap = "$space.3",
					ds.Text {
						ui.t("usage.breakdown.title"):get(),
						style = "heading",
						grow = 1,
					},
					ds.Segmented {
						value = range,
						label = ui.t("usage.breakdown.title") :: any,
						options = {
							{ value = "7d", label = ui.t("usage.breakdown.range_7d"):get() },
							{ value = "30d", label = ui.t("usage.breakdown.range_30d"):get() },
							{ value = "all", label = ui.t("usage.breakdown.range_all"):get() },
						},
					},
				},
				ui.presence(function(): string
					return range:get() .. "|" .. stats_key(stats:get())
				end, function(_: string): Node
					local now = stats:get() or s
					local agents = model.agents(now, range:get())
					local model_rows = ui.presence(function(): string
						return if show_all:get() then "all" else "top"
					end, function(which: string): Node
						local expanded = which == "all"
						local now_models = model.models(stats:get() or now, range:get())
						local shown: { model.Item } = {}
						local count = if expanded then #now_models.items else math.min(MODEL_ROWS, #now_models.items)
						for i = 1, count do
							table.insert(shown, now_models.items[i])
						end
						local trailing: Node? = nil
						if #now_models.items > MODEL_ROWS then
							local next_label = if expanded
								then ui.t("usage.show_less"):get()
								else ui.t("usage.show_all", { n = #now_models.items }):get()
							trailing = ui.row {
								w_full = true,
								items = "center",
								justify = "center",
								ds.Button {
									next_label,
									tone = "ghost",
									size = "sm",
									on_click = function()
										show_all:set(not expanded)
									end,
								},
							}
						end
						local items: { Node } = {
							block_title(ui.t("usage.breakdown.models"):get()),
							share_bar(now_models),
						}
						if #shown == 0 then
							table.insert(items, ui.text {
								ui.t("usage.no_range"):get(),
								text_size = "$font.size.sm",
								line_height = "$font.line.sm",
								color = "$text.tertiary",
							})
						else
							for i, item in shown do
								table.insert(items, entry_row("model", item, i))
							end
						end
						if trailing then
							table.insert(items, trailing)
						end
						return ui.column {
							id = "usage-models-list",
							w_full = true,
							gap = "$space.2",
							table.unpack(items),
						}
					end)
					local agent_children = breakdown_column("agent", ui.t("usage.breakdown.agents"):get(), agents)
					return ui.row {
						w_full = true,
						gap = "$space.6",
						items = "start",
						ui.column {
							id = "usage-agents-list",
							grow = 1,
							min_w = 0,
							gap = "$space.2",
							table.unpack(agent_children),
						},
						ui.column {
							grow = 1,
							min_w = 0,
							gap = "$space.2",
							model_rows,
						},
					}
				end),
			},
		}
		return ui.column { w_full = true, gap = "$space.5", metrics(s), body }
	end

	local content = ui.presence(phase, function(kind: string): Node
		if kind == "loading" then
			return loading_page()
		elseif kind == "empty" then
			return empty_page()
		elseif kind == "error" then
			local why = usage.now:get().error or ""
			if why == "timed out" then
				why = ui.t("usage.timeout"):get()
			end
			return ds.EmptyState {
				icon = "danger-triangle",
				title = ui.t("usage.error") :: any,
				body = why,
				action = { label = ui.t("usage.retry") :: any, on_click = usage.refresh },
			}
		end
		local s = stats:get()
		if not s then
			return ui.column { w_full = true }
		end
		return ready_page(s)
	end)

	local measure = ui.theme.get("nia.settings.measure") :: number?
	local ground, canvas = backdrop()
	return ui.column {
		id = "usage-page",
		w_full = true,
		h_full = true,
		relative = true,
		overflow = "hidden",
		bg = ui.raw(canvas, "the usage page's own canvas, a near-black ground for the halo, independent of the pane's grey"),
		-- (Read the local ledger again each time the page opens: the host
		-- answers from the engine, so a ledger changed while the page was
		-- away shows up. On mount, not in the view body: a call here would
		-- run on every redraw and feed its own answer back in.)
		on_mount = function()
			usage.refresh()
		end,
		ground,
		ui.scroll {
			grow = 1,
			min_h = 0,
			w_full = true,
			ui.column {
				w_full = true,
				items = "center",
				pt = "$space.6",
				pb = "$space.7",
				px = "$space.5",
				ui.column {
					w_full = true,
					max_w = measure,
					gap = "$space.5",
					ui.column {
						id = "usage-head",
						w_full = true,
						items = "center",
						gap = "$space.2",
						ds.Avatar { seed = person.seed, size = 64, label = person.name },
						ui.show(function(): boolean
							return person.name ~= ""
						end, ui.text {
							person.name,
							literal = true,
							text_size = "$font.size.xl",
							line_height = "$font.line.xl",
							weight = "$font.weight.semibold",
							color = "$text.primary",
						}),
						ui.row {
							items = "center",
							gap = "$nia.space.tight",
							ds.Icon { name = "laptop", size = 13, color = "$text.tertiary" },
							ds.Text {
								ui.t("usage.local_only"):get(),
								style = "caption",
								tone = "tertiary",
							},
						},
					},
					content,
				},
			},
		},
	}
end

return M
