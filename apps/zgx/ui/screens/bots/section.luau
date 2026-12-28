-- The Bots, as Orca keeps them in its sidebar: a line of its own saying
-- "Bots", a "+" at its right that makes a Bot, and under it each Bot a card
-- (its face, its name, and a line of what it is for). Choosing a card opens
-- that Bot's main chat, where the work is; its own chat is not listed again
-- among the projects below.
--
-- The line is always there, folded or not, with or without Bots: a person who
-- has none sees where to make one, and one who has them sees them at a glance.
--
--   Section.view()   the block (a Node)

local ds = require("@ds")
local bots = require("@account/bots")
local route = require("@app/screens/shell/route")
local wizard = require("@app/screens/bots/wizard")
local face = require("@app/screens/bots/face")

local M = {}

-- (The chats of the split showing: each of their sidebar rows selected too,
-- as the sidebar's own rows are.)
local split_grouped = ui.shared("split.grouped", {} :: { string })

-- (Open unless folded away: the way into a Bot is its card.)
local folded = ui.persist("shell_bots_folded", false)

-- One Bot's card: its face, its name, and what it is for — and when it
-- comes from another device, whose it is.
local function card(bot: bots.BotSummary): Node
	local from = ui.computed(function(): string
		if not bots.is_remote(bot) then
			return ""
		end
		return ui.t("bots.section.from_device", {
			device = bots.device_name(bot.deviceId),
		}):get()
	end)
	return ds.Surface {
		kind = "plain",
		depth = "flat",
		w_full = true,
		interactive = true,
		-- (Its main chat open — or beside it in a split: the card lights as
		-- an ordinary session's row does.)
		selected = function(): boolean
			local id = bot.homeChatId
			if not id then
				return false
			end
			if table.find(split_grouped:get(), id) then
				return true
			end
			local s = route.session:get()
			return s ~= nil and s.id == id
		end,
		on_click = function()
			if bot.homeChatId then
				route.open_session(bot.homeChatId)
			end
		end,
		ui.row {
			w_full = true,
			gap = "$space.3",
			items = "center",
			px = "$space.2",
			py = "$space.2",
			face.view { avatar = bot.avatar, avatar_file = bot.avatarFile, size = 36 },
			ui.column {
				grow = 1,
				min_w = 0,
				gap = "$space.1",
				ds.FadeText { bot.name, text_size = "$font.size.md", color = "$text.primary" },
				ui.show(ui.computed(function(): boolean
					return (bot.soulSummary or "") ~= ""
				end), ds.FadeText {
					bot.soulSummary or "",
					text_size = "$font.size.sm",
					color = "$text.tertiary",
				}),
				ui.show(ui.computed(function(): boolean
					return from:get() ~= ""
				end), ui.row {
					gap = "$space.1",
					items = "center",
					ds.Icon { name = "monitor", size = 11, color = "$text.tertiary" },
					ds.FadeText {
						function(): string
							return from:get()
						end,
						text_size = "$font.size.sm",
						color = "$text.tertiary",
					},
				}),
			},
		},
	}
end

-- No Bot yet: the same shape as a card, with the word and the way in.
local function empty_card(): Node
	return ds.Surface {
		kind = "plain",
		w_full = true,
		ui.column {
			w_full = true,
			gap = "$space.2",
			px = "$space.2",
			py = "$space.2",
			ds.Text { ui.t("bots.section.none_title"):get(), style = "body" },
			ds.Text { ui.t("bots.section.none_body"):get(), style = "caption", tone = "tertiary" },
		},
	}
end

-- (A section's title, as the sidebar's own are — Pinned, a section of
-- yours: quiet small words, brighter under the pointer — with the caret
-- that folds it right after them, where the count of a folded one stands.)
local function head(): Node
	local function mark(): string
		return if folded:get() then "alt-arrow-right" else "alt-arrow-down"
	end
	local function fold()
		folded:set(not folded:get())
	end
	return ui.row {
		id = "sidebar-bots-head",
		w_full = true,
		h = 24,
		items = "center",
		pl = "$space.2",
		pr = "$space.1",
		color = "$text.tertiary",
		cursor = "pointer",
		hover = { color = "$text.secondary" },
		ui.row {
			gap = "$space.1",
			items = "center",
			on_click = fold,
			ds.FadeText {
				ui.t("bots.section.title"):get(),
				text_size = "$font.size.xs",
				weight = "$font.weight.medium",
			},
			ds.Icon { name = mark, size = 12, color = "$text.tertiary" },
		},
		ui.div { grow = 1 },
		ds.IconButton {
			label = ui.t("bots.list.new"):get(),
			icon = "plus",
			size = "sm",
			tone = "quiet",
			on_click = function()
				wizard.open()
			end,
		},
	}
end

function M.view(): Node
	-- (The Bots are heard from the engine; until they are, the line stands
	-- alone: saying "no Bots yet" before anyone has said is a lie, and the
	-- cards take room the sessions below need.)
	local ready = ui.computed(function(): boolean
		return bots.state:get() == "ready"
	end)
	return ui.column {
		id = "sidebar-bots",
		w_full = true,
		gap = "$space.1",
		pt = "$space.2",
		head(),
		ui.show(ui.computed(function(): boolean
			return ready:get() and not folded:get()
		end), ui.column {
			w_full = true,
			gap = "$space.1",
			ui.each(bots.bots, function(bot: bots.BotSummary): Node
				return card(bot)
			end, {
				key = function(bot: bots.BotSummary): string
					return bot.id
				end,
				w_full = true,
				gap = "$space.1",
			}),
			ui.show(ui.computed(function(): boolean
				return ready:get() and #bots.bots:get() == 0
			end), empty_card()),
		}),
	}
end

return M
