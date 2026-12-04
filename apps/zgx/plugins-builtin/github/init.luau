--!strict
-- GitHub: your pull requests in Nia, as a plugin built only from what any
-- plugin can use. GitHub is asked through its CLI as you're signed in to it
-- on this Mac (`nia.run`, "commands": ["gh"]), what it says kept in the
-- plugin's own database (`nia.db`).
-- Everything it draws is Nia's design system, lent to plugins (`@ds`), so
-- it follows the template in use.
--
-- Step 1: each session's pull request beside its title in the sidebar, the
-- design system's pull request badge (badge.luau); its state and title in
-- the session's hover card (card_row.luau), not a tooltip; a click opens
-- its session and the pull request in that chat's panel.
--
-- Step 2: that pull request in the chat's panel (`github-pr` tabs), the
-- gallery's review: Summary, Code, Activity (viewer.luau).
--
-- Step 3: the pull request board, a page of its own (board.luau). And
-- notifications as your pull requests move (notices.luau).

local nia = require("./nia")("github")
local Badge = require("./badge")
local CardRow = require("./card_row")
-- GitHub through gh, as you're signed in on this Mac (pulls.luau), and each
-- session's pull request, kept up to date (watch.luau).
local pulls = require("./pulls")(nia)
local watch = require("./watch")(nia, pulls)
local Viewer = require("./viewer")(nia, pulls)
local Board = require("./board")(nia, pulls, Viewer)
-- Merged and closed pull requests, said (notices.luau).
require("./notices")(nia, watch)

nia.place {
	at = ".session-title",
	after = function(): Node
		local id = nia.need("session").id
		local pr = watch.pr(id)
		-- The row's session's panel (read here: a click comes later).
		local panel = nia.context("panel")
		return ui.show(function(): boolean
			return pr() ~= nil
		end, Badge {
			words = nia,
			pr = pr,
			on_open = function()
				local now = pr()
				if now and panel then
					-- Its session, then the pull request in its panel.
					nia.open({ session = id })
					panel.open_tab {
						kind = "github-pr",
						-- (Named by what it is: its title, its number while it has none.)
						title = if now.title and now.title ~= "" then now.title else `#{now.number}`,
						icon = "pull-request",
						data = { url = now.url, number = now.number, session = id },
					}
				end
			end,
		})
	end,
}

-- The same pull request in the session's hover card, a row under its
-- branch (Nia's card), where the badge's state and title are said: the
-- badge has no tooltip of its own.
nia.place {
	at = ".session-card-end",
	after = function(): Node
		local pr = watch.pr(nia.need("session").id)
		return ui.show(function(): boolean
			return pr() ~= nil
		end, CardRow(pr))
	end,
}

-- In the Git plugin's Changes head (its `git.branch` slot): this branch's
-- pull request, or Create pull request (git_slot.luau).
local GitSlot = require("./git_slot")(nia, watch)
nia.place {
	at = "slot:git.branch",
	after = GitSlot.build,
}

-- In the Git plugin's History: faces, pull requests, its page on GitHub
-- (git_history.luau).
require("./git_history")(nia, pulls)

-- In the panel home's details (core's `nia.panel.details` slot): the
-- session's pull request, under its branch (panel_row.luau).
nia.place {
	at = "slot:nia.panel.details",
	after = require("./panel_row")(nia, watch),
}

nia.tab("github-pr", function(tab: any): Node
	return Viewer { tab = tab }
end)

-- Step 3: the pull request board, a page of its own in the sidebar.
nia.page {
	id = "pulls",
	-- (A function: the sidebar's entry follows the language.)
	title = nia.t("page.pulls"),
	icon = "pull-request",
	build = function(page: any): Node
		-- (Props of its own: what a place gives is read-only. Its panel: the
		-- page's own, where a pull request opens as a tab.)
		return Board { page = page, panel = nia.context("panel") }
	end,
}
