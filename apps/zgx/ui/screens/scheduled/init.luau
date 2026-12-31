-- Scheduled tasks (screens/scheduled): the person's periodic agent runs.
--
-- Left: every task with its schedule, bound project, instruction excerpt and
-- latest result, with enable/pause, run-now, history, edit and delete.
-- Right: the selected task's run history — each run's status, when it ran,
-- its result or failure, the chat it ran in, and a cancel for a run still
-- going. The form is a dialog; deleting asks once.
--
-- Everything lives in the engine's ledger; the screens read `scheduled_tasks`
-- (the host's watch) and call the engine through `bots.call`.

local ds = require("@ds")
local material = require("@ds/material")
local toast = require("@ds/toast")
local route = require("@app/screens/shell/route")
local scheduled = require("@account/scheduled")
local sessions = require("@account/sessions")

local M = {}

local selected = ui.state("scheduled_selected", "" :: string)
local runs = ui.state("scheduled_runs", {} :: { scheduled.Run })
local runs_loading = ui.state("scheduled_runs_loading", false)
local runs_task = ui.state("scheduled_runs_task", "" :: string)

-- The form dialog.
local form_open = ui.state("scheduled_form_open", false)
local editing_id = ui.state("scheduled_editing_id", "" :: string)
local f_name = ui.state("scheduled_form_name", "")
local f_prompt = ui.state("scheduled_form_prompt", "")
local f_project = ui.state("scheduled_form_project", "" :: string)
local f_mode = ui.state("scheduled_form_mode", "interval" :: string)
local f_interval = ui.state("scheduled_form_interval", "1" :: string)
local f_unit = ui.state("scheduled_form_unit", "hours" :: string)
local f_time = ui.state("scheduled_form_time", "09:00" :: string)
local f_days = ui.state("scheduled_form_days", {} :: { number })
local f_enabled = ui.state("scheduled_form_enabled", true)
local f_destination = ui.state("scheduled_form_destination", "new_chat" :: string)
local saving = ui.state("scheduled_form_saving", false)
local form_error = ui.state("scheduled_form_error", "")

-- The task waiting for a delete confirmation.
local deleting_id = ui.state("scheduled_deleting", "" :: string)
local delete_open = ui.state("scheduled_delete_open", false)

local function err_text(err: any): string
	if type(err) == "table" and err.message then
		return tostring(err.message)
	end
	if type(err) == "string" then
		return err
	end
	return ui.t("scheduled.failed"):get()
end

local function load_runs(task_id: string)
	runs_task:set(task_id)
	runs_loading:set(true)
	scheduled.call("ListScheduledTaskRuns", { taskId = task_id, limit = 50 }):after(function(rows: any)
		if runs_task:peek() ~= task_id then
			return
		end
		runs_loading:set(false)
		runs:set(if type(rows) == "table" then rows else {})
	end, function(_err: any)
		if runs_task:peek() ~= task_id then
			return
		end
		runs_loading:set(false)
	end)
end

local function select(id: string)
	ui.batch(function()
		selected:set(id)
		runs:set({})
	end)
	load_runs(id)
end

local function reload_selected()
	local id = runs_task:peek()
	if id ~= "" then
		load_runs(id)
	end
end

local function open_create()
	ui.batch(function()
		editing_id:set("")
		f_name:set("")
		f_prompt:set("")
		f_project:set("")
		f_mode:set("daily")
		f_interval:set("1")
		f_unit:set("hours")
		f_time:set("09:00")
		f_days:set({ 0, 1, 2, 3, 4, 5, 6 })
		f_enabled:set(true)
		form_error:set("")
		saving:set(false)
		form_open:set(true)
	end)
end

local function open_edit(task: scheduled.Task)
	local schedule = task.schedule or ({ kind = "interval", everyMinutes = 60 } :: any)
	local days: { number } = {}
	if schedule.kind == "interval" then
		local every = math.max(1, math.floor(schedule.everyMinutes or 60))
		if every % 60 == 0 then
			f_interval:set(tostring(every // 60))
			f_unit:set("hours")
		else
			f_interval:set(tostring(every))
			f_unit:set("minutes")
		end
		f_time:set("09:00")
	else
		f_time:set(schedule.time or "09:00")
		for _, day in schedule.days or {} do
			table.insert(days, day)
		end
		f_interval:set("1")
		f_unit:set("hours")
	end
	ui.batch(function()
		editing_id:set(task.id)
		f_name:set(task.name or "")
		f_prompt:set(task.prompt or "")
		f_project:set(task.projectSpaceId or "")
		f_mode:set(if schedule.kind == "daily" then "daily" else "interval")
		f_days:set(days)
		f_enabled:set(task.enabled ~= false)
		form_error:set("")
		saving:set(false)
		form_open:set(true)
	end)
end

local function toggle_day(day: number)
	local current = f_days:peek()
	local next_days: { number } = {}
	local found = false
	for _, d in current do
		if d == day then
			found = true
		else
			table.insert(next_days, d)
		end
	end
	if not found then
		table.insert(next_days, day)
	end
	table.sort(next_days)
	f_days:set(next_days)
end

local function build_schedule(): (any, string?)
	if f_mode:peek() == "daily" then
		local time = string.gsub(f_time:peek(), "^%s*(.-)%s*$", "%1")
		return { kind = "daily", time = time, days = f_days:peek() }, nil
	end
	local amount = tonumber(f_interval:peek())
	if amount == nil or amount <= 0 or amount ~= math.floor(amount) then
		return nil, ui.t("scheduled.form.invalid_interval"):get()
	end
	local minutes = amount
	if f_unit:peek() == "hours" then
		minutes = amount * 60
	end
	return { kind = "interval", everyMinutes = minutes }, nil
end

local function close_form()
	if saving:peek() then
		return
	end
	form_open:set(false)
end

local function save()
	if saving:peek() then
		return
	end
	local name = string.gsub(f_name:peek(), "^%s*(.-)%s*$", "%1")
	local prompt = string.gsub(f_prompt:peek(), "^%s*(.-)%s*$", "%1")
	if name == "" or prompt == "" then
		form_error:set(ui.t("scheduled.form.required"):get())
		return
	end
	local schedule, problem = build_schedule()
	if schedule == nil then
		form_error:set(problem or ui.t("scheduled.failed"):get())
		return
	end
	local space_id = f_project:peek()
	local project_name = nil
	local project_path = nil
	if space_id ~= "" then
		for _, project in sessions.projects:get() do
			if project.id == space_id then
				project_name = project.name
				project_path = project.path
				break
			end
		end
		if project_name == nil then
			-- (A project that vanished: don't send a dangling binding.)
			space_id = ""
		end
	end
	local params = {
		name = name,
		prompt = prompt,
		projectSpaceId = if space_id ~= "" then space_id else nil,
		projectName = project_name,
		projectPath = project_path,
		schedule = schedule,
	}
	local editing = editing_id:peek()
	form_error:set("")
	saving:set(true)
	local method = if editing ~= "" then "UpdateScheduledTask" else "CreateScheduledTask"
	if editing ~= "" then
		params.taskId = editing
	end
	local function failed(err: any)
		ui.batch(function()
			saving:set(false)
			form_error:set(err_text(err))
		end)
	end
	local function saved(task: any)
		ui.batch(function()
			saving:set(false)
			form_open:set(false)
		end)
		scheduled.refresh()
		if type(task) == "table" and task.id then
			select(task.id)
		end
	end
	if editing ~= "" then
		-- The update keeps the task's existing enabled flag; carry the
		-- form's switch over once it lands, then show the fresh row.
		scheduled.call(method, params):after(function(task: any)
			scheduled.call("SetScheduledTaskEnabled", {
				taskId = editing,
				enabled = f_enabled:peek(),
			}):after(function()
				saved(task)
			end, function(_err: any)
				saved(task)
			end)
		end, failed)
	else
		params.enabled = f_enabled:peek()
		scheduled.call(method, params):after(saved, failed)
	end
end

local function toggle_enabled(task: scheduled.Task)
	local want = not task.enabled
	scheduled.call("SetScheduledTaskEnabled", { taskId = task.id, enabled = want }):after(function()
		scheduled.refresh()
	end, function(err: any)
		toast.show { title = err_text(err), tone = "danger" }
	end)
end

local function run_now(task: scheduled.Task)
	scheduled.call("RunScheduledTask", { taskId = task.id }):after(function()
		scheduled.refresh()
		if selected:peek() == task.id then
			load_runs(task.id)
		end
		toast.show { title = ui.t("scheduled.toast_started", { name = task.name }):get(), tone = "success" }
	end, function(err: any)
		toast.show { title = err_text(err), tone = "danger" }
		scheduled.refresh()
		if selected:peek() == task.id then
			load_runs(task.id)
		end
	end)
end

local function cancel_run(run: scheduled.Run)
	scheduled.call("CancelScheduledTaskRun", { runId = run.id }):after(function()
		reload_selected()
		scheduled.refresh()
	end, function(err: any)
		toast.show { title = err_text(err), tone = "danger" }
	end)
end

local function confirm_delete()
	local id = deleting_id:peek()
	if id == "" then
		return
	end
	scheduled.call("DeleteScheduledTask", { taskId = id }):after(function()
		ui.batch(function()
			delete_open:set(false)
			deleting_id:set("")
		end)
		if selected:peek() == id then
			selected:set("")
			runs:set({})
		end
		scheduled.refresh()
		toast.show { title = ui.t("scheduled.toast_deleted"):get(), tone = "success" }
	end, function(err: any)
		ui.batch(function()
			delete_open:set(false)
			deleting_id:set("")
		end)
		toast.show { title = err_text(err), tone = "danger" }
	end)
end

-- ---- list ----------------------------------------------------------------

local function last_run_line(task: scheduled.Task): string
	if not task.lastRunStatus then
		return ui.t("scheduled.never_run"):get()
	end
	local status = scheduled.status_name(task.lastRunStatus)
	local when = scheduled.ago(task.lastRunAt)
	local summary = task.lastRunSummary or ""
	if summary ~= "" then
		if #summary > 72 then
			summary = string.sub(summary, 1, 72) .. "…"
		end
		summary = string.gsub(summary, "\n", " ")
		return ui.t("scheduled.last_run_summary", { status = status, when = when, summary = summary }):get()
	end
	return ui.t("scheduled.last_run", { status = status, when = when }):get()
end

local function schedule_meta(task: scheduled.Task): string
	local parts = { scheduled.describe(task.schedule) }
	local project = if task.projectName and task.projectName ~= ""
		then task.projectName
		elseif task.projectSpaceId then ui.t("scheduled.project_bound"):get()
		else ui.t("scheduled.no_project"):get()
	table.insert(parts, ui.t("scheduled.project", { name = project }):get())
	if task.enabled and task.nextRunAt then
		table.insert(parts, ui.t("scheduled.next_run", { when = scheduled.when(task.nextRunAt) }):get())
	elseif not task.enabled then
		table.insert(parts, ui.t("scheduled.paused"):get())
	else
		table.insert(parts, ui.t("scheduled.next_run_none"):get())
	end
	return table.concat(parts, " · ")
end

local function task_row(task: scheduled.Task): Node
	local is_selected = ui.computed(function(): boolean
		return selected:get() == task.id
	end)
	local excerpt = string.gsub(task.prompt or "", "\n", " ")
	if #excerpt > 120 then
		excerpt = string.sub(excerpt, 1, 120) .. "…"
	end
	local description = schedule_meta(task) .. "\n" .. excerpt
	return ds.Settings.Row {
		label = function(): string
			return task.name
		end,
		badge = ds.Badge {
			if task.enabled then ui.t("scheduled.enabled"):get() else ui.t("scheduled.disabled"):get(),
			tone = if task.enabled then "success" else "neutral",
		},
		description = description,
		detail = last_run_line(task),
		control_wide = true,
		control = ui.row {
			gap = "$space.1",
			items = "center",
			shrink = 0,
			ds.Button {
				id = "scheduled-toggle-" .. task.id,
				if task.enabled then ui.t("scheduled.pause"):get() else ui.t("scheduled.resume"):get(),
				tone = "ghost",
				size = "sm",
				on_click = function()
					toggle_enabled(task)
				end,
			},
			ds.Button {
				id = "scheduled-run-" .. task.id,
				ui.t("scheduled.run_now"):get(),
				tone = "ghost",
				size = "sm",
				disabled = task.lastRunStatus == "running",
				on_click = function()
					run_now(task)
				end,
			},
			ds.Button {
				id = "scheduled-history-" .. task.id,
				ui.t("scheduled.history"):get(),
				tone = function(): any
					return if is_selected:get() then "secondary" else "ghost"
				end,
				size = "sm",
				on_click = function()
					select(task.id)
				end,
			},
			ds.Button {
				id = "scheduled-edit-" .. task.id,
				ui.t("scheduled.edit"):get(),
				tone = "ghost",
				size = "sm",
				on_click = function()
					open_edit(task)
				end,
			},
			ds.IconButton {
				label = ui.t("scheduled.delete"):get(),
				icon = "trash-bin-minimalistic",
				size = "sm",
				tone = "quiet",
				on_click = function()
					ui.batch(function()
						deleting_id:set(task.id)
						delete_open:set(true)
					end)
				end,
			},
		},
	}
end

-- ---- history panel -------------------------------------------------------

local function run_card(run: scheduled.Run): Node
	local status = run.status or "running"
	local trigger = if run.trigger == "manual"
		then ui.t("scheduled.run.trigger_manual"):get()
		else ui.t("scheduled.run.trigger_schedule"):get()
	local started = scheduled.when(run.startedAt)
	local meta = if run.finishedAt and scheduled.unix(run.finishedAt) and scheduled.unix(run.startedAt)
		then string.format("%s · %s · %ds", trigger, started, math.max(0, (scheduled.unix(run.finishedAt) or 0) - (scheduled.unix(run.startedAt) or 0)))
		else string.format("%s · %s", trigger, started)
	return ui.column {
		w_full = true,
		gap = "$space.2",
		pt = "$space.3",
		pb = "$space.3",
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.2",
			ds.Badge {
				scheduled.status_name(status),
				tone = scheduled.status_tone(status) :: any,
				look = if status == "running" then "solid" else "soft",
			},
			ui.text {
				meta,
				grow = 1,
				min_w = 0,
				text_size = "$font.size.xs",
				line_height = "$font.line.xs",
				color = "$text.tertiary",
			},
			if status == "running"
				then ds.Button {
					ui.t("scheduled.run.cancel"):get(),
					tone = "ghost",
					size = "xs",
					on_click = function()
						cancel_run(run)
					end,
				}
				else nil,
			if run.chatId and run.chatId ~= ""
				then ds.Button {
					ui.t("scheduled.run.open_chat"):get(),
					tone = "ghost",
					size = "xs",
					on_click = function()
						route.open_session(run.chatId)
					end,
				}
				else nil,
		},
		if run.summary and run.summary ~= ""
			then ui.text {
				run.summary,
				w_full = true,
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				color = "$text.primary",
			}
			else nil,
		if run.error and run.error ~= ""
			then ui.text {
				run.error,
				w_full = true,
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				color = "$danger",
			}
			else nil,
		if status == "running"
			then ui.text {
				ui.t("scheduled.run.running_hint"):get(),
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			}
			else nil,
	}
end

local function history_panel(task: scheduled.Task): Node
	local rows = ui.computed(function(): { scheduled.Run }
		local list: { scheduled.Run } = {}
		for _, run in runs:get() do
			if run.taskId == task.id then
				table.insert(list, run)
			end
		end
		return list
	end)
	return ui.column {
		id = "scheduled-history",
		w = 360,
		shrink = 0,
		h_full = true,
		min_h = 0,
		rounded = "$radius.xl",
		bg = material.pick("$nia.group.tint", "$nia.group.solid"),
		border = 1,
		border_color = "$nia.group.edge",
		overflow = "hidden",
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.2",
			px = "$space.3",
			pt = "$space.3",
			pb = "$space.2",
			ui.column {
				grow = 1,
				min_w = 0,
				gap = "$space.1",
				ui.text {
					ui.t("scheduled.history_title"):get(),
					text_size = "$font.size.md",
					weight = "$font.weight.medium",
					color = "$text.primary",
				},
				ui.text {
					task.name,
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				},
			},
			ds.IconButton {
				label = ui.t("scheduled.refresh"):get(),
				icon = "refresh",
				size = "sm",
				tone = "quiet",
				on_click = function()
					scheduled.refresh()
					load_runs(task.id)
				end,
			},
			ds.IconButton {
				label = ui.t("scheduled.close_history"):get(),
				icon = "close-circle",
				size = "sm",
				tone = "quiet",
				on_click = function()
					selected:set("")
					runs:set({})
				end,
			},
		},
		ui.scroll {
			id = "scheduled-history-scroll",
			grow = 1,
			w_full = true,
			min_h = 0,
			ui.column {
				w_full = true,
				gap = "$space.2",
				px = "$space.3",
				pt = "$space.2",
				pb = "$space.4",
				ui.column {
					w_full = true,
					gap = "$space.1",
					ui.text {
						ui.t("scheduled.instruction"):get(),
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					},
					ui.text {
						task.prompt,
						w_full = true,
						text_size = "$font.size.sm",
						line_height = "$font.line.sm",
						color = "$text.primary",
					},
				},
				ui.text {
					schedule_meta(task),
					w_full = true,
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				},
				ui.div {
					w_full = true,
					h = 1,
					bg = "$nia.group.edge",
				},
				ui.show(function(): boolean
					return runs_loading:get() and #rows:get() == 0
				end, ui.text {
					ui.t("scheduled.run.loading"):get(),
					text_size = "$font.size.sm",
					color = "$text.tertiary",
				}),
				ui.show(function(): boolean
					return not runs_loading:get() and #rows:get() == 0
				end, ui.column {
					w_full = true,
					gap = "$space.2",
					pt = "$space.4",
					items = "center",
					ui.text {
						ui.t("scheduled.run.empty_title"):get(),
						text_size = "$font.size.sm",
						weight = "$font.weight.medium",
						color = "$text.secondary",
					},
					ui.text {
						ui.t("scheduled.run.empty_body"):get(),
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					},
				}),
				ui.each(rows, function(run: scheduled.Run): Node
					return run_card(run)
				end, {
					key = function(run: scheduled.Run): string
						return run.id
					end,
					w_full = true,
				}),
			},
		},
	}
end

-- ---- form dialog ---------------------------------------------------------

local function project_options(): { any }
	local out: { any } = {
		{ value = "", label = ui.t("scheduled.form.no_project"):get() },
	}
	local seen: { [string]: boolean } = { [""] = true }
	for _, project in sessions.projects:get() do
		if not seen[project.id] then
			seen[project.id] = true
			table.insert(out, { value = project.id, label = project.name })
		end
	end
	local current = f_project:get()
	if current ~= "" and not seen[current] then
		local task = scheduled.task(editing_id:peek())
		table.insert(out, {
			value = current,
			label = if task and task.projectName then task.projectName else current,
		})
	end
	return out
end

local function project_hint(): string
	local current = f_project:get()
	if current ~= "" then
		for _, project in sessions.projects:get() do
			if project.id == current then
				return ui.t("scheduled.form.project_path_hint", { path = project.path or project.name }):get()
			end
		end
		local task = scheduled.task(editing_id:peek())
		if task and task.projectPath and task.projectPath ~= "" then
			return ui.t("scheduled.form.project_path_hint", { path = task.projectPath }):get()
		end
	end
	return ui.t("scheduled.form.project_hint"):get()
end

local function field_label(text: string): Node
	return ui.text {
		text,
		text_size = "$font.size.sm",
		line_height = "$font.line.sm",
		weight = "$font.weight.medium",
		color = "$text.secondary",
	}
end

-- The weekdays as one segmented row of toggles: every day picked by
-- default, none picked means every day too (the engine's own rule).
local function day_picker(): Node
	local buttons = {}
	local DAYS = { 0, 1, 2, 3, 4, 5, 6 }
	for _, day in DAYS do
		local chosen = ui.computed(function(): boolean
			for _, d in f_days:get() do
				if d == day then
					return true
				end
			end
			return false
		end)
		table.insert(buttons, ui.div {
			grow = 1,
			basis = 0,
			min_w = 0,
			ds.Button {
				id = "scheduled-day-" .. tostring(day),
				w_full = true,
				scheduled.weekday_short(day),
				tone = function(): any
					return if chosen:get() then "secondary" else "ghost"
				end,
				size = "sm",
				on_click = function()
					toggle_day(day)
				end,
			},
		})
	end
	return ui.row {
		grow = 1,
		min_w = 0,
		gap = "$nia.space.hair",
		p = "$nia.space.hair",
		h = 32,
		items = "center",
		rounded = "$radius.md",
		bg = "$nia.secondary.bg",
		table.unpack(buttons),
	}
end

local function schedule_controls(): Node
	local unit_options = {
		{ value = "minutes", label = ui.t("scheduled.form.unit_minutes"):get() },
		{ value = "hours", label = ui.t("scheduled.form.unit_hours"):get() },
	}
	return ui.column {
		w_full = true,
		gap = "$space.3",
		-- (The schedule kind, as the tabs T3 Code puts beside "Schedule".)
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.3",
			field_label(ui.t("scheduled.form.schedule_label"):get()),
			ui.div { grow = 1 },
			ds.Segmented {
				id = "scheduled-mode",
				value = f_mode,
				h = 32,
				options = {
					{ value = "daily", label = ui.t("scheduled.form.mode_daily"):get() },
					{ value = "interval", label = ui.t("scheduled.form.mode_interval"):get() },
				},
			},
		},
		ui.show(function(): boolean
			return f_mode:get() == "daily"
		end, ui.column {
			w_full = true,
			gap = "$space.2",
			ui.row {
				w_full = true,
				items = "center",
				gap = "$space.2",
				field_label(ui.t("scheduled.form.run_at"):get()),
				ds.TextField {
					value = f_time,
					placeholder = "09:00",
					w = 110,
				},
				field_label(ui.t("scheduled.form.days_label"):get()),
				day_picker(),
			},
			ui.text {
				ui.t("scheduled.form.days_hint"):get(),
				text_size = "$font.size.xs",
				line_height = "$font.line.xs",
				color = "$text.tertiary",
			},
		}),
		ui.show(function(): boolean
			return f_mode:get() == "interval"
		end, ui.column {
			w_full = true,
			gap = "$space.2",
			ui.row {
				w_full = true,
				items = "center",
				gap = "$space.2",
				field_label(ui.t("scheduled.form.interval_label"):get()),
				ds.TextField {
					value = f_interval,
					placeholder = "1",
					w = 110,
				},
				ds.Select {
					value = f_unit,
					options = unit_options,
					w = 180,
				},
			},
			ui.text {
				ui.t("scheduled.form.interval_hint"):get(),
				text_size = "$font.size.xs",
				line_height = "$font.line.xs",
				color = "$text.tertiary",
			},
		}),
	}
end

local function enabled_row(): Node
	return ui.row {
		w_full = true,
		items = "center",
		gap = "$space.3",
		ui.column {
			grow = 1,
			min_w = 0,
			gap = "$nia.space.hair",
			ui.text {
				ui.t("scheduled.form.enabled_label"):get(),
				text_size = "$font.size.md",
				line_height = "$font.line.md",
				weight = "$font.weight.medium",
				color = "$text.primary",
			},
			ui.text {
				ui.t("scheduled.form.enabled_hint"):get(),
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				color = "$text.secondary",
				wrap = true,
			},
		},
		ds.Switch {
			id = "scheduled-enabled",
			value = f_enabled,
			label = ui.t("scheduled.form.enabled_label"):get(),
		},
	}
end

local function form_dialog(): Node
	local editing = ui.computed(function(): boolean
		return editing_id:get() ~= ""
	end)
	return ds.Dialog {
		open = form_open,
		title = function(): string
			return if editing:get()
				then ui.t("scheduled.form.edit_title"):get()
				else ui.t("scheduled.form.create_title"):get()
		end,
		size = "md",
		on_dismiss = close_form,
		hold = function()
			return saving:get()
		end,
		confirm = {
			label = function(): string
				return if editing:get()
					then ui.t("scheduled.form.save"):get()
					else ui.t("scheduled.form.create"):get()
			end,
			on_click = save,
			keep_open = true,
			busy = saving,
			disabled = function(): boolean
				return string.gsub(f_name:get(), "%s", "") == ""
					or string.gsub(f_prompt:get(), "%s", "") == ""
			end,
		},
		cancel = ui.t("scheduled.form.cancel"):get(),
		ui.column {
			w_full = true,
			gap = "$space.4",
			ui.text {
				ui.t("scheduled.form.description"):get(),
				w_full = true,
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				color = "$text.secondary",
				wrap = true,
			},
			ds.TextField {
				id = "scheduled-form-name",
				value = f_name,
				label = ui.t("scheduled.form.name_label"):get(),
				placeholder = ui.t("scheduled.form.name_placeholder"):get(),
				autofocus = true,
				w_full = true,
			},
			ds.Select {
				id = "scheduled-form-destination",
				value = f_destination,
				options = {
					{ value = "new_chat", label = ui.t("scheduled.form.destination_new"):get() },
				},
				label = ui.t("scheduled.form.destination_label"):get(),
				hint = ui.t("scheduled.form.destination_hint"):get(),
				w_full = true,
			},
			ds.Select {
				id = "scheduled-form-project",
				value = f_project,
				options = project_options,
				label = ui.t("scheduled.form.project_label"):get(),
				hint = project_hint,
				w_full = true,
			},
			ds.TextArea {
				id = "scheduled-form-prompt",
				value = f_prompt,
				label = ui.t("scheduled.form.prompt_label"):get(),
				placeholder = ui.t("scheduled.form.prompt_placeholder"):get(),
				hint = ui.t("scheduled.form.prompt_hint"):get(),
				rows = 5,
				max_rows = 12,
				w_full = true,
			},
			schedule_controls(),
			ui.div { w_full = true, h = 1, bg = "$nia.group.rule" },
			enabled_row(),
			ui.show(function(): boolean
				return form_error:get() ~= ""
			end, ds.Callout {
				tone = "danger",
				title = ui.t("scheduled.form.failed_title"):get(),
				body = form_error,
			}),
		},
	}
end

local function delete_dialog(): Node
	return ds.Dialog {
		open = delete_open,
		title = ui.t("scheduled.delete_title"):get(),
		size = "sm",
		tone = "danger",
		body = function(): string
			local task = scheduled.task(deleting_id:get())
			local name = if task then task.name else ""
			return ui.t("scheduled.delete_body", { name = name }):get()
		end,
		confirm = {
			label = ui.t("scheduled.delete_confirm"):get(),
			on_click = confirm_delete,
		},
		cancel = ui.t("scheduled.form.cancel"):get(),
	}
end

-- ---- page ----------------------------------------------------------------

function M.view(): Node
	scheduled.refresh()
	local selected_task = ui.computed(function(): scheduled.Task?
		return scheduled.task(selected:get())
	end)
	return ui.column {
		id = "scheduled-page",
		w_full = true,
		h_full = true,
		pt = "$space.4",
		pb = "$space.4",
		pl = "$space.5",
		pr = "$space.5",
		ui.column {
			w_full = true,
			h_full = true,
			max_w = 1040,
			gap = "$space.4",
			ui.row {
				w_full = true,
				items = "center",
				gap = "$space.3",
				ui.column {
					grow = 1,
					min_w = 0,
					gap = "$space.1",
					ds.Text { ui.t("scheduled.title"):get(), style = "title" },
					ds.Text {
						ui.t("scheduled.description"):get(),
						style = "body",
						tone = "secondary",
					},
				},
				ds.Button {
					id = "scheduled-new",
					ui.row {
						gap = "$space.2",
						items = "center",
						ds.Icon { name = "calendar", size = 14 },
						ui.t("scheduled.new"):get(),
					},
					tone = "primary",
					size = "sm",
					on_click = open_create,
				},
			},
			ui.show(function(): boolean
				return scheduled.state:get() == "ready" and #scheduled.tasks:get() == 0
			end, ds.EmptyState {
				icon = "calendar",
				title = ui.t("scheduled.empty_title"):get(),
				body = ui.t("scheduled.empty_body"):get(),
				action = {
					label = ui.t("scheduled.new"):get(),
					on_click = open_create,
				},
			}),
			ui.show(function(): boolean
				return scheduled.state:get() ~= "ready" and #scheduled.tasks:get() == 0
			end, ui.text {
				ui.t("scheduled.loading"):get(),
				text_size = "$font.size.sm",
				color = "$text.tertiary",
			}),
			ui.show(function(): boolean
				return scheduled.state:get() == "ready" and #scheduled.tasks:get() > 0
			end, ui.row {
				grow = 1,
				min_h = 0,
				w_full = true,
				gap = "$space.4",
				items = "stretch",
				ui.scroll {
					id = "scheduled-list-scroll",
					grow = 1,
					min_w = 0,
					h_full = true,
					ui.column {
						w_full = true,
						pb = "$space.4",
						ds.Settings.Section {
							title = ui.t("scheduled.list_title"):get(),
							ds.Settings.Group {
								ui.each(scheduled.tasks, function(task: scheduled.Task): Node
									return task_row(task)
								end, {
									key = function(task: scheduled.Task): string
										return task.id
									end,
								}),
							},
						},
					},
				},
				ui.presence(function(): string
					local task = selected_task:get()
					return if task then task.id else ""
				end, function(_id: string): Node
					local task = selected_task:get()
					if task then
						return history_panel(task)
					end
					return ui.column {}
				end),
			}),
		},
		form_dialog(),
		delete_dialog(),
	}
end

return M
