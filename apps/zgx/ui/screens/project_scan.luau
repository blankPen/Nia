-- The projects a scan found, as ticked rows: shared by setup's Projects
-- step and Settings → Projects' scan dialog (account/project_scan holds the
-- scan itself). Each row is a checkbox with the folder's name and where it
-- is; the header row ticks or clears every one. What an agent's session log
-- said is the row's hint (Claude Code, Codex, OpenCode). The states are the
-- scan's: looking, nothing found, the engine's refusal, and the list.

local ds = require("@ds")
local scan = require("@account/project_scan")

local M = {}

local function key(path: string): string
	return (string.gsub(path, "[/\\]+$", ""))
end

-- The agents whose logs a candidate came from, in words.
local function agents(c: scan.Candidate): string?
	local names: { string } = {}
	local known: { [string]: string } = { claude = "Claude Code", codex = "Codex", opencode = "OpenCode" }
	for _, source in c.sources or {} do
		local name = known[source] or source
		table.insert(names, name)
	end
	return if #names > 0 then table.concat(names, ", ") else nil
end

local function row(c: scan.Candidate): Node
	local k = key(c.path)
	-- What it is, then where, then which agent saw it.
	local hint = c.path
	local seen = agents(c)
	if seen then
		hint = `{hint} · {seen}`
	end
	return ui.column {
		w_full = true,
		px = "$space.4",
		py = "$space.3",
		ds.Checkbox {
			value = function(): boolean
				return scan.selected:get()[k] == true
			end,
			on_change = function(on: boolean)
				scan.set_selected(c.path, on)
			end,
			label = c.name,
			description = hint,
		},
	}
end

-- Ticking or clearing all of them, while there is more than one to do it
-- to.
local function select_all(): Node
	return ui.show(function(): boolean
		return #scan.available:get() > 1
	end, ui.column {
		w_full = true,
		px = "$space.4",
		py = "$space.2",
		ds.Checkbox {
			value = function(): boolean
				return scan.all_selected()
			end,
			mixed = function(): boolean
				return scan.some_selected()
			end,
			on_change = function(on: boolean)
				scan.select_all(on)
			end,
			label = ui.t("settings.projects.scan_select_all"),
		},
	})
end

local function retry(): { label: Message, on_click: () -> () }
	return { label = ui.t("settings.projects.scan_again"), on_click = scan.scan }
end

-- The list, its states keyed by the scan's own.
function M.list(): Node
	return ui.presence(function(): string
		return scan.state:get()
	end, function(state: string): Node
		if state == "scanning" then
			return ui.column {
				w_full = true,
				label = ui.t("settings.projects.scanning"),
				live = "polite",
				gap = "$space.2",
				ds.SkeletonRow { title = 120, line = 260 },
				ds.SkeletonRow { title = 160, line = 220 },
				ds.SkeletonRow { title = 140, line = 240 },
			}
		elseif state == "failed" then
			return ds.Callout {
				tone = "danger",
				title = ui.t("settings.projects.scan_failed") :: any,
				body = function(): string
					return scan.error:get() or ""
				end,
				action = retry(),
			}
		elseif state == "ready" then
			return ui.presence(function(): string
				return if #scan.available:get() == 0 then "none" else "some"
			end, function(kind: string): Node
				if kind == "none" then
					return ds.EmptyState {
						icon = "folder-with-files",
						title = ui.t("settings.projects.scan_none") :: any,
						body = ui.t("settings.projects.scan_none_body") :: any,
						size = "sm",
					}
				end
				return ui.column {
					w_full = true,
					gap = "$space.3",
					select_all(),
					ds.Settings.Group {
						ui.each(scan.available, row, {
							key = function(c: scan.Candidate): string
								return c.path
							end,
						}),
					},
					ui.show(function(): boolean
						return scan.truncated:get()
					end, ui.text {
						ui.t("settings.projects.scan_truncated"),
						text_size = "$font.size.sm",
						color = "$text.tertiary",
						wrap = true,
					}),
				}
			end, { w_full = true, enter = { opacity = { 0, 1 }, duration = 120 } })
		end
		-- (Idle: the caller starts a scan as it opens.)
		return ui.column { w_full = true }
	end, { w_full = true, enter = { opacity = { 0, 1 }, duration = 120 } })
end

return M
