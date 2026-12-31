-- Scheduled tasks (screens/scheduled): the person's periodic agent runs.
--
-- Left: every task with its schedule, bound project, instruction excerpt and
-- latest result, with enable/pause, run-now, history, edit and delete.
-- Right: the selected task's run history — each run's status, when it ran,
-- its result or failure, the chat it ran in, and a cancel for a run still
-- going. The form is a dialog laid out after T3 Code's "New task" sheet:
-- Runs on (device), Name, Destination (thread mode), Project + Workspace,
-- Base branch (with Start from remote), Checkout path, Prompt, Model, the
-- Schedule tabs (At a time / Once / Every interval / On webhook), Enabled,
-- Cancel and Create task. Deleting asks once.
--
-- Everything lives in the engine's ledger; the screens read `scheduled_tasks`
-- (the host's watch) and call the engine through `bots.call`.

local ds = require("@ds")
local material = require("@ds/material")
local toast = require("@ds/toast")
local route = require("@app/screens/shell/route")
local scheduled = require("@account/scheduled")
local sessions = require("@account/sessions")
local chat = require("@app/screens/chat/store")

local M = {}

local selected = ui.state("scheduled_selected", "" :: string)
local runs = ui.state("scheduled_runs", {} :: { scheduled.Run })
local runs_loading = ui.state("scheduled_runs_loading", false)
local runs_task = ui.state("scheduled_runs_task", "" :: string)

-- The form dialog.
local form_open = ui.state("scheduled_form_open", false)
local editing_id = ui.state("scheduled_editing_id", "" :: string)
local f_device = ui.state("scheduled_form_device", "" :: string)
local f_name = ui.state("scheduled_form_name", "")
local f_prompt = ui.state("scheduled_form_prompt", "")
local f_thread = ui.state("scheduled_form_thread", "new_thread" :: string)
local f_orig_thread = ui.state("scheduled_form_orig_thread", "" :: string)
local f_orig_chat = ui.state("scheduled_form_orig_chat", "" :: string)
local f_project = ui.state("scheduled_form_project", "" :: string)
local f_workspace = ui.state("scheduled_form_workspace", "worktree" :: string)
local f_base = ui.state("scheduled_form_base", "" :: string)
local f_origin = ui.state("scheduled_form_origin", true)
local f_checkout = ui.state("scheduled_form_checkout", "" :: string)
local f_model = ui.state("scheduled_form_model", "" :: string)
local f_model_auto = ui.state("scheduled_form_model_auto", false)
local f_mode = ui.state("scheduled_form_mode", "fixed" :: string)
local f_interval = ui.state("scheduled_form_interval", "15" :: string)
local f_time = ui.state("scheduled_form_time", "09:00" :: string)
local f_days = ui.state("scheduled_form_days", { 0, 1, 2, 3, 4 } :: { number })
local f_once = ui.state("scheduled_form_once", nil :: number?)
local f_age = ui.state("scheduled_form_age", "" :: string)
local f_replay = ui.state("scheduled_form_replay", "")
local f_coalesce = ui.state("scheduled_form_coalesce", "")
local f_window = ui.state("scheduled_form_window", "" :: string)
local f_filters = ui.state("scheduled_form_filters", {} :: { any })
local filter_seq = ui.state("scheduled_filter_seq", 0)
-- Each filter row's live fields, kept outside the reactive list (a value
-- put into `ui.state` is plain data, not State objects): the list holds
-- `{ id, path, op, val }` for its keys and order, the states here hold
-- what the row's inputs edit.
local filter_states: { [number]: any } = {}
local f_sig_on = ui.state("scheduled_form_sig_on", false)
local f_sig_header = ui.state("scheduled_form_sig_header", "x-hub-signature-256")
local f_sig_prefix = ui.state("scheduled_form_sig_prefix", "sha256=")
local f_sig_encoding = ui.state("scheduled_form_sig_encoding", "hex" :: string)
local f_sig_secret = ui.state("scheduled_form_sig_secret", "")
local f_has_secret = ui.state("scheduled_form_has_secret", false)
local f_token = ui.state("scheduled_form_token", "")
local f_url = ui.state("scheduled_form_url", "")
local f_has_endpoint = ui.state("scheduled_form_has_endpoint", false)
local f_enabled = ui.state("scheduled_form_enabled", true)
local branches = ui.state("scheduled_form_branches", {} :: { string })
local branches_path = ui.state("scheduled_form_branches_path", "")
local branches_loading = ui.state("scheduled_form_branches_loading", false)
local last_mode = ui.state("scheduled_form_last_mode", "")
local saving = ui.state("scheduled_form_saving", false)
local form_error = ui.state("scheduled_form_error", "")
local form_scroll = ui.state("scheduled_form_scroll", 0)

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

local function trim(s: string): string
	return (string.gsub(s, "^%s*(.-)%s*$", "%1"))
end

local function parse_int(s: string): number?
	local t = trim(s)
	if not string.match(t, "^%d+$") then
		return nil
	end
	return tonumber(t)
end

-- The next full hour, local time, as Unix seconds.
local function next_hour(): number
	local t = os.date("*t", os.time() + 3600)
	t.min = 0
	t.sec = 0
	return os.time(t)
end

local function local_device(): string
	local here = sessions.here:get()
	if type(here) == "string" and here ~= "" then
		return here
	end
	for _, d in sessions.devices:get() do
		if d.here then
			return d.id
		end
	end
	return ""
end

local function device_name_of(id: string): string
	for _, d in sessions.devices:get() do
		if d.id == id then
			return d.name or ""
		end
	end
	return ""
end

local function project_path_of(id: string): string
	if id == "" then
		return ""
	end
	for _, p in sessions.projects:get() do
		if p.id == id then
			return p.path or ""
		end
	end
	local task = scheduled.task(editing_id:peek())
	if task and task.projectSpaceId == id and task.projectPath then
		return task.projectPath
	end
	return ""
end

local function default_project_for(device: string): string
	for _, p in sessions.projects:get() do
		if device == "" or p.device == nil or p.device == "" or p.device == device then
			return p.id
		end
	end
	return ""
end

local function model_key(m: any): string
	return tostring(m.harness) .. "/" .. tostring(m.value)
end

local function first_model(): string
	local cat = chat.catalog:get()
	local fallback = ""
	for _, m in cat.models or {} do
		local key = model_key(m)
		if fallback == "" then
			fallback = key
		end
		if m.default then
			return key
		end
	end
	return fallback
end

local function model_in_catalog(key: string): boolean
	for _, m in chat.catalog:get().models or {} do
		if model_key(m) == key then
			return true
		end
	end
	return false
end

local function make_filter_row(path: string, op: string, val: string): any
	local n = filter_seq:peek() + 1
	filter_seq:set(n)
	local id = tostring(n)
	local s_path = ui.state("scheduled_filter_path_" .. id, "")
	local s_op = ui.state("scheduled_filter_op_" .. id, "equals" :: string)
	local s_val = ui.state("scheduled_filter_val_" .. id, "")
	ui.batch(function()
		s_path:set(path)
		s_op:set(op)
		s_val:set(val)
	end)
	filter_states[n] = { path = s_path, op = s_op, val = s_val }
	return { id = n, path = path, op = op, val = val }
end

local function add_filter()
	local list = table.clone(f_filters:peek())
	table.insert(list, make_filter_row("", "equals", ""))
	f_filters:set(list)
end

local function remove_filter(id: number)
	local next_list = {}
	for _, row in f_filters:peek() do
		if row.id ~= id then
			table.insert(next_list, row)
		end
	end
	f_filters:set(next_list)
end

local function load_branches()
	local path = project_path_of(f_project:peek())
	if path == "" then
		branches_path:set("")
		branches_loading:set(false)
		branches:set({})
		return
	end
	if path == branches_path:peek() and #branches:peek() > 0 then
		return
	end
	branches_path:set(path)
	branches_loading:set(true)
	branches:set({})
	scheduled.call("ListBranches", { repoPath = path }):after(function(rows: any)
		if branches_path:peek() ~= path then
			return
		end
		local list: { string } = {}
		if type(rows) == "table" then
			for _, name in rows do
				if type(name) == "string" and name ~= "" then
					table.insert(list, name)
				end
			end
		end
		branches_loading:set(false)
		branches:set(list)
		if f_base:peek() == "" and #list > 0 then
			f_base:set(list[1])
		end
	end, function(_err: any)
		if branches_path:peek() ~= path then
			return
		end
		branches_loading:set(false)
	end)
end

local function project_changed(value: any)
	ui.batch(function()
		f_project:set(tostring(value))
		f_base:set("")
		branches_path:set("")
		branches:set({})
	end)
	load_branches()
end

local function device_changed(value: any)
	local id = tostring(value)
	local here = local_device()
	ui.batch(function()
		f_device:set(id)
		branches_path:set("")
		branches:set({})
		if id ~= "" then
			local current = f_project:peek()
			local belongs = false
			for _, p in sessions.projects:get() do
				if p.id == current then
					belongs = p.device == nil or p.device == "" or p.device == id
					break
				end
			end
			if not belongs then
				f_project:set(default_project_for(id))
			end
		end
		f_base:set("")
		f_model_auto:set(true)
	end)
	local remote = ""
	if id ~= "" and id ~= here then
		remote = id
	end
	pcall(chat.catalog_on, if remote ~= "" then remote else nil)
	pcall(chat.load_catalog)
	load_branches()
end

local function on_model_change(value: any)
	ui.batch(function()
		f_model:set(tostring(value))
		f_model_auto:set(false)
	end)
end

local function new_token(): string
	local parts = {}
	for _ = 1, 4 do
		table.insert(parts, string.format("%04x", math.random(0, 0xffff)))
	end
	return "wh_" .. table.concat(parts)
end

local function rotate_token()
	local token = new_token()
	local url = f_url:peek()
	local base = string.match(url, "^(.*)/[^/]+$")
	f_token:set(token)
	if base then
		f_url:set(base .. "/" .. token)
	else
		f_url:set(token)
	end
	toast.show { title = ui.t("scheduled.toast_rotated"):get(), tone = "success" }
end

local function copy_url()
	local url = f_url:peek()
	if url == "" then
		return
	end
	pcall(ui.clipboard.write, url)
	toast.show { title = ui.t("scheduled.toast_copied"):get(), tone = "success" }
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
	local here = local_device()
	local project = default_project_for(here)
	local cat = chat.catalog:peek()
	local model = if cat.state == "ready" then first_model() else ""
	ui.batch(function()
		editing_id:set("")
		f_device:set(here)
		f_name:set("")
		f_prompt:set("")
		f_thread:set("new_thread")
		f_orig_thread:set("")
		f_orig_chat:set("")
		f_project:set(project)
		f_workspace:set("worktree")
		f_base:set("")
		f_origin:set(true)
		f_checkout:set("")
		f_model:set(model)
		f_model_auto:set(true)
		f_mode:set("fixed")
		f_interval:set("15")
		f_time:set("09:00")
		f_days:set({ 0, 1, 2, 3, 4 })
		f_once:set(nil)
		f_age:set("")
		f_replay:set("")
		f_coalesce:set("")
		f_window:set("")
		f_filters:set({})
		f_sig_on:set(false)
		f_sig_header:set("x-hub-signature-256")
		f_sig_prefix:set("sha256=")
		f_sig_encoding:set("hex")
		f_sig_secret:set("")
		f_has_secret:set(false)
		f_token:set("")
		f_url:set("")
		f_has_endpoint:set(false)
		f_enabled:set(true)
		branches:set({})
		branches_path:set("")
		branches_loading:set(false)
		last_mode:set("")
		form_error:set("")
		form_scroll:set(0)
		saving:set(false)
		form_open:set(true)
	end)
	pcall(chat.catalog_on, nil)
	pcall(chat.load_catalog)
	load_branches()
end

local function open_edit(task: scheduled.Task)
	local schedule = task.schedule or ({ kind = "interval", everyMinutes = 60 } :: any)
	local mode = "fixed"
	local interval = "15"
	local time = "09:00"
	local days: { number } = { 0, 1, 2, 3, 4 }
	local once: number? = nil
	local age = ""
	local replay = ""
	local coalesce = ""
	local window = ""
	local filters: { any } = {}
	local sig_on = false
	local sig_header = "x-hub-signature-256"
	local sig_prefix = "sha256="
	local sig_encoding = "hex"
	local token = ""
	local url = ""
	if schedule.kind == "interval" then
		mode = "interval"
		interval = tostring(math.max(1, math.floor(schedule.everyMinutes or 15)))
	elseif schedule.kind == "once" then
		mode = "once"
		once = scheduled.unix(schedule.runAt) or next_hour()
	elseif schedule.kind == "webhook" then
		mode = "webhook"
		url = if task.webhook then task.webhook.url or "" else ""
		token = schedule.endpointToken or string.match(url, "/([^/]+)$") or ""
		if schedule.maxDeliveryAgeMinutes then
			age = tostring(schedule.maxDeliveryAgeMinutes)
		end
		local dedupe = schedule.dedupe
		if dedupe then
			replay = dedupe.replayKey or ""
			coalesce = dedupe.coalesceKey or ""
			if dedupe.coalesceWindowSeconds then
				window = tostring(dedupe.coalesceWindowSeconds)
			end
		end
		for _, f in schedule.filters or {} do
			local op = f.op or "equals"
			local val = ""
			if type(f.value) == "table" then
				local items = {}
				for _, item in f.value do
					table.insert(items, tostring(item))
				end
				val = table.concat(items, ", ")
			elseif f.value ~= nil then
				val = tostring(f.value)
			end
			table.insert(filters, make_filter_row(f.path or "", op, val))
		end
		local sig = schedule.signature
		if sig then
			sig_on = true
			sig_header = sig.header or "x-hub-signature-256"
			if sig.prefix ~= nil then
				sig_prefix = sig.prefix
			else
				sig_prefix = ""
			end
			sig_encoding = if sig.encoding == "base64" then "base64" else "hex"
		end
	else
		mode = "fixed"
		time = schedule.time or "09:00"
		days = {}
		for _, day in schedule.days or {} do
			table.insert(days, day)
		end
		if #days == 0 then
			days = { 0, 1, 2, 3, 4, 5, 6 }
		end
		table.sort(days)
	end
	local thread = task.threadMode or "new_thread"
	local here = local_device()
	local device = if task.deviceId and task.deviceId ~= "" then task.deviceId else here
	local ws = "root"
	local base = ""
	local origin = true
	local checkout = ""
	local workspace = task.workspace
	if workspace and workspace.kind == "worktree" then
		ws = "worktree"
		base = workspace.baseRef or ""
		origin = workspace.startFromOrigin ~= false
	elseif workspace and workspace.kind == "existingWorktree" then
		ws = "existing_worktree"
		checkout = workspace.worktreePath or ""
	end
	local model = ""
	local model_auto = true
	if task.model then
		model = tostring(task.model.harness) .. "/" .. tostring(task.model.model)
		model_auto = false
	end
	local has_endpoint = token ~= "" or url ~= ""
	ui.batch(function()
		editing_id:set(task.id)
		f_device:set(device)
		f_name:set(task.name or "")
		f_prompt:set(task.prompt or "")
		f_thread:set(thread)
		f_orig_thread:set(thread)
		f_orig_chat:set(task.chatId or "")
		f_project:set(task.projectSpaceId or "")
		f_workspace:set(ws)
		f_base:set(base)
		f_origin:set(origin)
		f_checkout:set(checkout)
		f_model:set(model)
		f_model_auto:set(model_auto)
		f_mode:set(mode)
		f_interval:set(interval)
		f_time:set(time)
		f_days:set(days)
		f_once:set(once)
		f_age:set(age)
		f_replay:set(replay)
		f_coalesce:set(coalesce)
		f_window:set(window)
		f_filters:set(filters)
		f_sig_on:set(sig_on)
		f_sig_header:set(sig_header)
		f_sig_prefix:set(sig_prefix)
		f_sig_encoding:set(sig_encoding)
		f_sig_secret:set("")
		f_has_secret:set(task.webhook ~= nil and task.webhook.hasSecret == true)
		f_token:set(token)
		f_url:set(url)
		f_has_endpoint:set(has_endpoint)
		f_enabled:set(task.enabled ~= false)
		branches:set({})
		branches_path:set("")
		branches_loading:set(false)
		last_mode:set("")
		form_error:set("")
		form_scroll:set(0)
		saving:set(false)
		form_open:set(true)
	end)
	local remote = ""
	if device ~= "" and device ~= here then
		remote = device
	end
	pcall(chat.catalog_on, if remote ~= "" then remote else nil)
	pcall(chat.load_catalog)
	load_branches()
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
	if #next_days == 0 then
		return
	end
	table.sort(next_days)
	f_days:set(next_days)
end

local function build_filters(): (any, string?)
	local out: { any } = {}
	for _, row in f_filters:peek() do
		local st = filter_states[row.id]
		if st then
			local path = trim(st.path:peek())
			local op = tostring(st.op:peek())
			if path == "" then
				return nil, ui.t("scheduled.form.invalid_filter"):get()
			end
			if op == "exists" then
				table.insert(out, { path = path, op = op })
			elseif op == "in" then
				local items: { string } = {}
				local raw = st.val:peek()
				for piece in string.gmatch(raw .. ",", "([^,]*),") do
					local item = trim(piece)
					if item ~= "" then
						table.insert(items, item)
					end
				end
				if #items == 0 then
					return nil, ui.t("scheduled.form.invalid_filter"):get()
				end
				table.insert(out, { path = path, op = op, value = items })
			else
				local value = trim(st.val:peek())
				if value == "" then
					return nil, ui.t("scheduled.form.invalid_filter"):get()
				end
				table.insert(out, { path = path, op = op, value = value })
			end
		end
	end
	return out, nil
end

local function build_schedule(): (any, string?)
	local mode = f_mode:peek()
	if mode == "fixed" then
		local raw = trim(f_time:peek())
		local hh, mm = string.match(raw, "^(%d%d?):(%d%d)$")
		local hour = tonumber(hh)
		local minute = tonumber(mm)
		if hour == nil or minute == nil or hour < 0 or hour > 23 or minute < 0 or minute > 59 then
			return nil, ui.t("scheduled.form.invalid_time"):get()
		end
		local days: { number } = {}
		for _, d in f_days:peek() do
			table.insert(days, d)
		end
		if #days == 0 then
			return nil, ui.t("scheduled.form.invalid_days"):get()
		end
		table.sort(days)
		return { kind = "daily", time = string.format("%02d:%02d", hour, minute), days = days }, nil
	elseif mode == "once" then
		local at = f_once:peek()
		if at == nil then
			return nil, ui.t("scheduled.form.invalid_once"):get()
		end
		return { kind = "once", runAt = os.date("!%Y-%m-%dT%H:%M:%SZ", at) }, nil
	elseif mode == "interval" then
		local n = parse_int(f_interval:peek())
		if n == nil or n < 1 or n > 10080 then
			return nil, ui.t("scheduled.form.invalid_interval"):get()
		end
		return { kind = "interval", everyMinutes = n }, nil
	end
	-- webhook
	local filters, problem = build_filters()
	if filters == nil then
		return nil, problem
	end
	local age: number? = nil
	local age_raw = trim(f_age:peek())
	if age_raw ~= "" then
		local n = parse_int(age_raw)
		if n == nil or n < 1 or n > 1440 then
			return nil, ui.t("scheduled.form.invalid_age"):get()
		end
		age = n
	end
	local replay = trim(f_replay:peek())
	local coalesce = trim(f_coalesce:peek())
	local window: number? = nil
	local window_raw = trim(f_window:peek())
	if window_raw ~= "" then
		local n = parse_int(window_raw)
		if n == nil or n < 10 or n > 3600 then
			return nil, ui.t("scheduled.form.invalid_window"):get()
		end
		window = n
	end
	local out: any = { kind = "webhook", endpointToken = f_token:peek(), filters = filters }
	if age ~= nil then
		out.maxDeliveryAgeMinutes = age
	end
	if replay ~= "" or coalesce ~= "" then
		local dedupe: any = {}
		if replay ~= "" then
			dedupe.replayKey = replay
		end
		if coalesce ~= "" then
			dedupe.coalesceKey = coalesce
		end
		if window ~= nil and coalesce ~= "" then
			dedupe.coalesceWindowSeconds = window
		end
		out.dedupe = dedupe
	end
	if f_sig_on:peek() then
		local header = trim(f_sig_header:peek())
		local secret = f_sig_secret:peek()
		if header == "" or (secret == "" and not f_has_secret:peek()) then
			return nil, ui.t("scheduled.form.signature_required"):get()
		end
		out.signature = {
			header = header,
			prefix = f_sig_prefix:peek(),
			encoding = if f_sig_encoding:peek() == "base64" then "base64" else "hex",
		}
	end
	return out, nil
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
	local name = trim(f_name:peek())
	local prompt = trim(f_prompt:peek())
	local editing = editing_id:peek()
	local existing = scheduled.task(editing)
	local space_id = f_project:peek()
	local model_raw = f_model:peek()
	local mh, mm = string.match(model_raw, "^([^/]+)/(.+)$")
	if name == "" or prompt == "" or space_id == "" or mh == nil or mm == nil then
		form_error:set(ui.t("scheduled.form.incomplete"):get())
		return
	end
	local ws = f_workspace:peek()
	local base = trim(f_base:peek())
	local checkout = trim(f_checkout:peek())
	if ws == "worktree" and base == "" then
		form_error:set(ui.t("scheduled.form.base_required"):get())
		return
	end
	if ws == "existing_worktree" and checkout == "" then
		form_error:set(ui.t("scheduled.form.checkout_required"):get())
		return
	end
	local schedule, problem = build_schedule()
	if schedule == nil then
		form_error:set(problem or ui.t("scheduled.failed"):get())
		return
	end
	local project_name = nil
	local project_path = nil
	for _, project in sessions.projects:get() do
		if project.id == space_id then
			project_name = project.name
			project_path = project.path
			break
		end
	end
	if project_name == nil and existing and existing.projectSpaceId == space_id then
		project_name = existing.projectName
		project_path = existing.projectPath
	end
	if project_name == nil then
		form_error:set(ui.t("scheduled.form.incomplete"):get())
		return
	end
	local workspace: any
	if ws == "root" then
		workspace = { kind = "root" }
	elseif ws == "existing_worktree" then
		workspace = { kind = "existingWorktree", worktreePath = checkout }
	else
		workspace = { kind = "worktree", baseRef = base, startFromOrigin = f_origin:peek() }
	end
	local device = f_device:peek()
	local here = local_device()
	local device_id = nil
	local device_name = nil
	if device ~= "" then
		if device ~= here then
			device_id = device
			local n = device_name_of(device)
			if n ~= "" then
				device_name = n
			elseif existing and existing.deviceId == device then
				device_name = existing.deviceName
			else
				device_name = device
			end
		elseif existing and existing.deviceId == device then
			device_id = existing.deviceId
			device_name = existing.deviceName or device_name_of(device)
		end
	end
	local params: any = {
		name = name,
		prompt = prompt,
		projectSpaceId = space_id,
		projectName = project_name,
		projectPath = project_path,
		deviceId = device_id,
		deviceName = device_name,
		threadMode = f_thread:peek(),
		workspace = workspace,
		model = { harness = mh, model = mm },
		schedule = schedule,
	}
	if f_mode:peek() == "webhook" and f_sig_on:peek() and f_sig_secret:peek() ~= "" then
		params.webhookSecret = f_sig_secret:peek()
	end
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
	if task.threadMode then
		table.insert(parts, scheduled.thread_mode_name(task.threadMode))
	end
	if task.workspace then
		table.insert(parts, scheduled.workspace_name(task.workspace))
	end
	local is_webhook = task.schedule ~= nil and task.schedule.kind == "webhook"
	if not is_webhook then
		if task.enabled and task.nextRunAt then
			table.insert(parts, ui.t("scheduled.next_run", { when = scheduled.when(task.nextRunAt) }):get())
		elseif not task.enabled then
			table.insert(parts, ui.t("scheduled.paused"):get())
		else
			table.insert(parts, ui.t("scheduled.next_run_none"):get())
		end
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
	local trigger
	if run.trigger == "manual" then
		trigger = ui.t("scheduled.run.trigger_manual"):get()
	elseif run.trigger == "webhook" then
		trigger = ui.t("scheduled.run.trigger_webhook"):get()
	else
		trigger = ui.t("scheduled.run.trigger_schedule"):get()
	end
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

local function field_label(text: string): Node
	return ui.text {
		text,
		text_size = "$font.size.sm",
		line_height = "$font.line.sm",
		weight = "$font.weight.medium",
		color = "$text.secondary",
	}
end

local function device_options(): { any }
	local out: { any } = {}
	local seen: { [string]: boolean } = {}
	for _, d in sessions.devices:get() do
		if not seen[d.id] then
			seen[d.id] = true
			table.insert(out, {
				value = d.id,
				label = d.name,
				icon = if d.platform == "macos" then "laptop" else "monitor",
			})
		end
	end
	local cur = f_device:get()
	if cur ~= "" and not seen[cur] then
		local task = scheduled.task(editing_id:peek())
		local name = cur
		if task and task.deviceId == cur and task.deviceName and task.deviceName ~= "" then
			name = task.deviceName
		end
		table.insert(out, { value = cur, label = name, icon = "monitor" })
	end
	return out
end

local function destination_options(): { any }
	return {
		{ value = "new_thread", label = ui.t("scheduled.form.destination_new"):get() },
		{ value = "continue", label = ui.t("scheduled.form.destination_continue"):get() },
		{ value = "fresh_session", label = ui.t("scheduled.form.destination_fresh"):get() },
	}
end

local function destination_hint(): string
	local mode = f_thread:get()
	local bound = f_orig_chat:get() ~= "" and f_orig_thread:get() == mode
	local key = "scheduled.form.destination_hint_new"
	if mode == "continue" then
		key = if bound then "scheduled.form.destination_hint_continue_bound" else "scheduled.form.destination_hint_continue"
	elseif mode == "fresh_session" then
		key = if bound then "scheduled.form.destination_hint_fresh_bound" else "scheduled.form.destination_hint_fresh"
	end
	return ui.t(key):get()
end

local function project_options(): { any }
	local device = f_device:get()
	local out: { any } = {}
	local seen: { [string]: boolean } = {}
	for _, p in sessions.projects:get() do
		local fits = device == "" or p.device == nil or p.device == "" or p.device == device
		if fits and not seen[p.id] then
			seen[p.id] = true
			table.insert(out, { value = p.id, label = p.name })
		end
	end
	local cur = f_project:get()
	if cur ~= "" and not seen[cur] then
		local task = scheduled.task(editing_id:peek())
		local name = cur
		if task and task.projectSpaceId == cur and task.projectName and task.projectName ~= "" then
			name = task.projectName
		end
		table.insert(out, { value = cur, label = name })
	end
	return out
end

local function workspace_options(): { any }
	return {
		{ value = "worktree", label = ui.t("scheduled.form.workspace_worktree"):get() },
		{ value = "root", label = ui.t("scheduled.form.workspace_root"):get() },
		{ value = "existing_worktree", label = ui.t("scheduled.form.workspace_existing"):get() },
	}
end

local function base_options(): { any }
	local key = if f_origin:get()
		then "scheduled.form.base_branch_from_remote"
		else "scheduled.form.base_branch_from"
	local out: { any } = {}
	local seen: { [string]: boolean } = {}
	for _, name in branches:get() do
		if not seen[name] then
			seen[name] = true
			table.insert(out, {
				value = name,
				label = ui.t(key, { branch = name }):get(),
				icon = "git-branch",
			})
		end
	end
	local cur = f_base:get()
	if cur ~= "" and not seen[cur] then
		table.insert(out, {
			value = cur,
			label = ui.t(key, { branch = cur }):get(),
			icon = "git-branch",
		})
	end
	return out
end

local function base_placeholder(): string
	if branches_loading:get() then
		return ui.t("scheduled.form.base_branch_loading"):get()
	end
	return ui.t("scheduled.form.base_branch_empty"):get()
end

local function model_options(): { any }
	local cat = chat.catalog:get()
	local groups: { [string]: string } = {}
	for _, h in cat.harnesses or {} do
		groups[h.id] = h.label
	end
	local out: { any } = {}
	local seen: { [string]: boolean } = {}
	for _, m in cat.models or {} do
		local key = model_key(m)
		if not seen[key] then
			seen[key] = true
			table.insert(out, {
				value = key,
				label = m.label or key,
				group = groups[m.harness] or m.harness,
			})
		end
	end
	local cur = f_model:get()
	if cur ~= "" and not seen[cur] then
		local task = scheduled.task(editing_id:peek())
		if task and task.model and (tostring(task.model.harness) .. "/" .. tostring(task.model.model)) == cur then
			table.insert(out, {
				value = cur,
				label = task.model.model,
				group = groups[task.model.harness] or task.model.harness,
			})
		else
			table.insert(out, { value = cur, label = cur })
		end
	end
	return out
end

local function filter_op_options(): { any }
	return {
		{ value = "equals", label = ui.t("scheduled.form.filter_op_equals"):get() },
		{ value = "notEquals", label = ui.t("scheduled.form.filter_op_not_equals"):get() },
		{ value = "in", label = ui.t("scheduled.form.filter_op_in"):get() },
		{ value = "startsWith", label = ui.t("scheduled.form.filter_op_starts_with"):get() },
		{ value = "exists", label = ui.t("scheduled.form.filter_op_exists"):get() },
	}
end

local function filter_row(row: any): Node
	local st = filter_states[row.id]
	if st == nil then
		return ui.row {}
	end
	return ui.row {
		w_full = true,
		items = "center",
		gap = "$space.2",
		ds.TextField {
			value = st.path,
			placeholder = "body.action",
			size = "sm",
			grow = 1,
			min_w = 0,
		},
		ds.Select {
			value = st.op,
			options = filter_op_options,
			size = "sm",
			w = 150,
		},
		ui.show(function(): boolean
			return st.op:get() ~= "exists"
		end, ds.TextField {
			value = st.val,
			placeholder = function(): string
				if st.op:get() == "in" then
					return ui.t("scheduled.form.filter_value_many_placeholder"):get()
				end
				return ui.t("scheduled.form.filter_value_placeholder"):get()
			end,
			size = "sm",
			grow = 1,
			min_w = 0,
		}),
		ds.IconButton {
			label = ui.t("scheduled.form.filter_remove"):get(),
			icon = "trash-bin-minimalistic",
			size = "sm",
			tone = "quiet",
			on_click = function()
				remove_filter(row.id)
			end,
		},
	}
end

-- The weekdays as one segmented row of toggles: Monday to Friday picked by
-- default, and the last one left can't be cleared.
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

local function webhook_controls(): Node
	return ui.column {
		w_full = true,
		gap = "$space.4",
		-- Endpoint URL, a Copy and a Rotate (or, before the first save, a
		-- line saying the URL comes after saving).
		ui.column {
			w_full = true,
			gap = "$space.2",
			field_label(ui.t("scheduled.form.webhook_url_label"):get()),
			ui.show(function(): boolean
				return f_has_endpoint:get()
			end, ui.row {
				w_full = true,
				items = "center",
				gap = "$space.2",
				ds.TextField {
					value = f_url,
					disabled = true,
					grow = 1,
					min_w = 0,
				},
				ds.Button {
					id = "scheduled-webhook-copy",
					ui.row {
						gap = "$space.1",
						items = "center",
						ds.Icon { name = "copy", size = 14 },
						ui.t("scheduled.form.webhook_copy"):get(),
					},
					tone = "secondary",
					size = "sm",
					on_click = copy_url,
				},
				ds.Button {
					id = "scheduled-webhook-rotate",
					ui.t("scheduled.form.webhook_rotate"):get(),
					tone = "secondary",
					size = "sm",
					on_click = rotate_token,
				},
			}),
			ui.show(function(): boolean
				return not f_has_endpoint:get()
			end, ui.text {
				ui.t("scheduled.form.webhook_url_pending"):get(),
				text_size = "$font.size.sm",
				color = "$text.tertiary",
			}),
		},
		-- Skip requests older than N minutes.
		ui.column {
			w_full = true,
			gap = "$space.2",
			field_label(ui.t("scheduled.form.webhook_age_label"):get()),
			ui.row {
				w_full = true,
				items = "center",
				gap = "$space.2",
				ds.TextField {
					value = f_age,
					placeholder = ui.t("scheduled.form.webhook_age_placeholder"):get(),
					inputmode = "numeric",
					w = 120,
					size = "sm",
				},
				ui.text {
					ui.t("scheduled.form.webhook_age_hint"):get(),
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				},
			},
		},
		-- Filters (up to 16): every one of them has to match.
		ui.column {
			w_full = true,
			gap = "$space.2",
			field_label(ui.t("scheduled.form.filters_label"):get()),
			ui.text {
				ui.t("scheduled.form.filters_hint"):get(),
				w_full = true,
				text_size = "$font.size.xs",
				line_height = "$font.line.xs",
				color = "$text.tertiary",
				wrap = true,
			},
			ui.each(f_filters, filter_row, {
				key = function(row: any): string
					return tostring(row.id)
				end,
				w_full = true,
			}),
			ui.row {
				ds.Button {
					id = "scheduled-filter-add",
					ui.row {
						gap = "$space.1",
						items = "center",
						ds.Icon { name = "plus", size = 14 },
						ui.t("scheduled.form.filter_add"):get(),
					},
					tone = "ghost",
					size = "sm",
					disabled = function(): boolean
						return #f_filters:get() >= 16
					end,
					on_click = add_filter,
				},
			},
		},
		-- Duplicate request key.
		ui.column {
			w_full = true,
			gap = "$space.2",
			ds.TextField {
				value = f_replay,
				label = ui.t("scheduled.form.replay_label"):get(),
				placeholder = ui.t("scheduled.form.replay_placeholder"):get(),
				hint = ui.t("scheduled.form.replay_hint"):get(),
				size = "sm",
				w_full = true,
			},
			ui.text {
				ui.t("scheduled.form.replay_help"):get(),
				w_full = true,
				text_size = "$font.size.xs",
				line_height = "$font.line.xs",
				color = "$text.tertiary",
				wrap = true,
			},
		},
		-- Coalesce key and window.
		ui.column {
			w_full = true,
			gap = "$space.2",
			ui.row {
				w_full = true,
				gap = "$space.3",
				items = "start",
				ui.column {
					grow = 1,
					basis = 0,
					min_w = 0,
					ds.TextField {
						value = f_coalesce,
						label = ui.t("scheduled.form.coalesce_label"):get(),
						placeholder = ui.t("scheduled.form.coalesce_placeholder"):get(),
						hint = ui.t("scheduled.form.coalesce_hint"):get(),
						size = "sm",
						w_full = true,
					},
				},
				ui.column {
					grow = 1,
					basis = 0,
					min_w = 0,
					ds.TextField {
						value = f_window,
						label = ui.t("scheduled.form.coalesce_window_label"):get(),
						placeholder = ui.t("scheduled.form.coalesce_window_placeholder"):get(),
						hint = ui.t("scheduled.form.coalesce_window_hint"):get(),
						inputmode = "numeric",
						size = "sm",
						w_full = true,
					},
				},
			},
			ui.text {
				ui.t("scheduled.form.coalesce_help"):get(),
				w_full = true,
				text_size = "$font.size.xs",
				line_height = "$font.line.xs",
				color = "$text.tertiary",
				wrap = true,
			},
		},
		-- Require signature: header, prefix, encoding, shared secret.
		ui.column {
			w_full = true,
			gap = "$space.3",
			ui.row {
				w_full = true,
				items = "center",
				gap = "$space.3",
				ui.column {
					grow = 1,
					min_w = 0,
					gap = "$nia.space.hair",
					ui.text {
						ui.t("scheduled.form.signature_label"):get(),
						text_size = "$font.size.sm",
						line_height = "$font.line.sm",
						weight = "$font.weight.medium",
						color = "$text.primary",
					},
					ui.text {
						ui.t("scheduled.form.signature_hint"):get(),
						text_size = "$font.size.xs",
						line_height = "$font.line.xs",
						color = "$text.tertiary",
						wrap = true,
					},
				},
				ds.Switch {
					value = f_sig_on,
					label = ui.t("scheduled.form.signature_label"):get(),
				},
			},
			ui.show(function(): boolean
				return f_sig_on:get()
			end, ui.column {
				w_full = true,
				gap = "$space.3",
				ui.row {
					w_full = true,
					gap = "$space.2",
					items = "start",
					ds.TextField {
						value = f_sig_header,
						label = ui.t("scheduled.form.signature_header_label"):get(),
						size = "sm",
						grow = 2,
						min_w = 0,
					},
					ds.TextField {
						value = f_sig_prefix,
						label = ui.t("scheduled.form.signature_prefix_label"):get(),
						placeholder = ui.t("scheduled.form.signature_prefix_placeholder"):get(),
						size = "sm",
						grow = 1,
						min_w = 0,
					},
					ds.Select {
						value = f_sig_encoding,
						options = {
							{ value = "hex", label = ui.t("scheduled.form.signature_encoding_hex"):get() },
							{ value = "base64", label = ui.t("scheduled.form.signature_encoding_base64"):get() },
						},
						label = ui.t("scheduled.form.signature_encoding_label"):get(),
						size = "sm",
						w = 120,
					},
				},
				ds.TextField {
					value = f_sig_secret,
					password = true,
					label = ui.t("scheduled.form.signature_secret_label"):get(),
					placeholder = function(): string
						if f_has_secret:get() then
							return ui.t("scheduled.form.signature_secret_unchanged"):get()
						end
						return ui.t("scheduled.form.signature_secret_placeholder"):get()
					end,
					size = "sm",
					w_full = true,
				},
			}),
		},
	}
end

local function schedule_controls(): Node
	return ui.column {
		w_full = true,
		gap = "$space.3",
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
					{ value = "fixed", label = ui.t("scheduled.form.mode_fixed"):get() },
					{ value = "once", label = ui.t("scheduled.form.mode_once"):get() },
					{ value = "interval", label = ui.t("scheduled.form.mode_interval"):get() },
					{ value = "webhook", label = ui.t("scheduled.form.mode_webhook"):get() },
				},
			},
		},
		ui.show(function(): boolean
			return f_mode:get() == "fixed"
		end, ui.row {
			w_full = true,
			items = "center",
			gap = "$space.2",
			field_label(ui.t("scheduled.form.run_at"):get()),
			ds.TextField {
				value = f_time,
				placeholder = "09:00",
				w = 96,
			},
			field_label(ui.t("scheduled.form.on_word"):get()),
			day_picker(),
		}),
		ui.show(function(): boolean
			return f_mode:get() == "once"
		end, ui.column {
			w_full = true,
			gap = "$space.2",
			field_label(ui.t("scheduled.form.once_label"):get()),
			ui.column {
				w = 300,
				ds.DatePicker {
					id = "scheduled-once",
					value = f_once,
					min = function(): number
						return os.time()
					end,
					on_change = function(at: number)
						f_once:set(at)
					end,
				},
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
				field_label(ui.t("scheduled.form.run_every"):get()),
				ds.TextField {
					value = f_interval,
					placeholder = "15",
					inputmode = "numeric",
					w = 96,
				},
				field_label(ui.t("scheduled.form.run_every_unit"):get()),
			},
			ui.text {
				ui.t("scheduled.form.interval_hint"):get(),
				text_size = "$font.size.xs",
				line_height = "$font.line.xs",
				color = "$text.tertiary",
			},
		}),
		ui.show(function(): boolean
			return f_mode:get() == "webhook"
		end, webhook_controls()),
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
		body = ui.t("scheduled.form.description"),
		size = "lg",
		-- The form scrolls inside the dialog once it passes this height, so
		-- the title and the buttons stay in view on tall windows too.
		max_h = 600,
		scroll_offset = form_scroll,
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
			gap = "$space.3",
			ds.Select {
				id = "scheduled-form-device",
				value = f_device,
				options = device_options,
				label = ui.t("scheduled.form.device_label"):get(),
				placeholder = ui.t("scheduled.form.device_placeholder"):get(),
				on_change = device_changed,
				w_full = true,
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
				value = f_thread,
				options = destination_options,
				label = ui.t("scheduled.form.destination_label"):get(),
				hint = destination_hint,
				w_full = true,
			},
			ui.row {
				w_full = true,
				gap = "$space.4",
				items = "start",
				ui.column {
					grow = 1,
					basis = 0,
					min_w = 0,
					ds.Select {
						id = "scheduled-form-project",
						value = f_project,
						options = project_options,
						label = ui.t("scheduled.form.project_label"):get(),
						placeholder = ui.t("scheduled.form.project_placeholder"):get(),
						on_change = project_changed,
						w_full = true,
					},
				},
				ui.column {
					grow = 1,
					basis = 0,
					min_w = 0,
					ds.Select {
						id = "scheduled-form-workspace",
						value = f_workspace,
						options = workspace_options,
						label = ui.t("scheduled.form.workspace_label"):get(),
						w_full = true,
					},
				},
			},
			ui.show(function(): boolean
				return f_workspace:get() == "worktree"
			end, ui.column {
				w_full = true,
				gap = "$space.3",
				ds.Select {
					id = "scheduled-form-base",
					value = f_base,
					options = base_options,
					label = ui.t("scheduled.form.base_branch_label"):get(),
					placeholder = base_placeholder,
					on_change = function(value: any)
						f_base:set(tostring(value))
					end,
					w_full = true,
				},
				ui.row {
					w_full = true,
					items = "center",
					gap = "$space.3",
					ui.column {
						grow = 1,
						min_w = 0,
						gap = "$nia.space.hair",
						ui.text {
							ui.t("scheduled.form.start_from_remote"):get(),
							text_size = "$font.size.sm",
							line_height = "$font.line.sm",
							weight = "$font.weight.medium",
							color = "$text.primary",
						},
						ui.text {
							ui.t("scheduled.form.start_from_remote_hint"):get(),
							text_size = "$font.size.xs",
							line_height = "$font.line.xs",
							color = "$text.tertiary",
							wrap = true,
						},
					},
					ds.Switch {
						value = f_origin,
						label = ui.t("scheduled.form.start_from_remote"):get(),
					},
				},
			}),
			ui.show(function(): boolean
				return f_workspace:get() == "existing_worktree"
			end, ds.TextField {
				id = "scheduled-form-checkout",
				value = f_checkout,
				label = ui.t("scheduled.form.checkout_path_label"):get(),
				placeholder = ui.t("scheduled.form.checkout_path_placeholder"):get(),
				w_full = true,
			}),
			ui.column {
				w_full = true,
				gap = "$space.2",
				ds.TextArea {
					id = "scheduled-form-prompt",
					value = f_prompt,
					label = ui.t("scheduled.form.prompt_label"):get(),
					placeholder = ui.t("scheduled.form.prompt_placeholder"):get(),
					rows = 5,
					max_rows = 12,
					w_full = true,
				},
				ui.show(function(): boolean
					return f_mode:get() == "webhook"
				end, ui.text {
					ui.t("scheduled.form.webhook_placeholders"):get(),
					w_full = true,
					text_size = "$font.size.xs",
					line_height = "$font.line.xs",
					color = "$text.tertiary",
					wrap = true,
				}),
			},
			ds.Select {
				id = "scheduled-form-model",
				value = f_model,
				options = model_options,
				label = ui.t("scheduled.form.model_label"):get(),
				placeholder = ui.t("scheduled.form.model_placeholder"):get(),
				on_change = on_model_change,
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
				body = function(): string
					return form_error:get()
				end,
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

-- ---- reactivity between the form's parts --------------------------------

-- Switching into Once fills a date when none is picked yet; switching into
-- On webhook fills the default prompt when the prompt is still empty.
ui.effect(function()
	local mode = f_mode:get()
	local open = form_open:get()
	if not open then
		if last_mode:peek() ~= "" then
			last_mode:set("")
		end
		return
	end
	local prev = last_mode:peek()
	if prev == mode then
		return
	end
	last_mode:set(mode)
	if mode == "once" and f_once:peek() == nil then
		f_once:set(next_hour())
	end
	if mode == "webhook" and prev ~= "" and trim(f_prompt:peek()) == "" then
		f_prompt:set(ui.t("scheduled.form.webhook_default_prompt"):get())
	end
end)

-- A task saved before models were recorded picks the catalog's first model
-- once the catalog is ready (and after a device switch, its own).
ui.effect(function()
	if not form_open:get() or not f_model_auto:get() then
		return
	end
	if chat.catalog:get().state ~= "ready" then
		return
	end
	local cur = f_model:get()
	if cur == "" or not model_in_catalog(cur) then
		local pick = first_model()
		if pick ~= "" and pick ~= cur then
			f_model:set(pick)
		end
	end
end)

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
