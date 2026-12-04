-- The local-project scan's own logic (account/project_scan): what a scan
-- offers (never a folder this Mac already has a project for, nor one it
-- just added), that the five most recently used ones are ticked to start
-- with, and that Import adds the ticked folders one at a time, counting
-- what went and leaving a failure in the list. The engine's scan itself (Claude Code / Codex / OpenCode logs, worktrees,
-- temporary folders) is tested in crates/engine/src/project_scan.rs; here
-- the host's answers are stood in for by ui/project_scan_fixture.luau.

local function open(): any
	local app = mount("project_scan_fixture.luau")
	app:resize(900, 700)
	app:frames(5)
	return app
end

local function has(calls: { string }, wanted: string): boolean
	for _, call in calls do
		if call == wanted then
			return true
		end
	end
	return false
end

test("a project scan offers what this Mac has no project for yet, all ticked", function()
	local app = open()
	app:command("project_scan.run")
	app:frames(5)
	expect(app:state("project_scan_state")).to_be("ready")
	local found = app:state("project_scan_found") :: any
	expect(#found).to_be(3)
	local ticked = app:state("project_scan_selected") :: any
	-- The folder already a project here isn't offered; the other two are
	-- ticked, so one click imports them.
	expect(ticked["/work/recent"]).to_be(true)
	expect(ticked["/work/old"]).to_be(true)
	expect(ticked["/work/existing"]).to_be(nil)
end)

test("a project scan ticks only the five most recently used by default", function()
	local app = open()
	app:command("project_scan.run_many")
	app:frames(5)
	expect(app:state("project_scan_state")).to_be("ready")
	local found = app:state("project_scan_found") :: any
	expect(#found).to_be(8)
	-- Newest first, whatever order the engine sent them in.
	expect(found[1].path).to_be("/work/new5")
	local ticked = app:state("project_scan_selected") :: any
	local n = 0
	for _, on in ticked do
		if on then
			n += 1
		end
	end
	-- The five most recent (new5 … new1), not all seven offered.
	expect(n).to_be(5)
	expect(ticked["/work/new5"]).to_be(true)
	expect(ticked["/work/new4"]).to_be(true)
	expect(ticked["/work/new3"]).to_be(true)
	expect(ticked["/work/new2"]).to_be(true)
	expect(ticked["/work/new1"]).to_be(true)
	expect(ticked["/work/recent"]).to_be(nil)
	expect(ticked["/work/old"]).to_be(nil)
end)

test("a project scan doesn't offer a folder it has just imported", function()
	local app = open()
	app:command("project_scan.run")
	app:command("project_scan.import")
	app:frames(5)
	-- Scan again in the same run: what was added is not offered again, and
	-- the only other folder was already a project.
	app:command("project_scan.run")
	app:frames(5)
	local imported = app:state("project_scan_imported") :: any
	expect(imported["/work/recent"]).to_be(true)
	expect(imported["/work/old"]).to_be(true)
	local ticked = app:state("project_scan_selected") :: any
	local n = 0
	for _, on in ticked do
		if on then
			n += 1
		end
	end
	expect(n).to_be(0)
end)

test("a project scan's import adds every ticked folder, and takes them out of the list", function()
	local app = open()
	app:command("project_scan.run")
	app:command("project_scan.import")
	app:frames(5)
	local result = app:state("project_scan_result") :: any
	expect(result.imported).to_be(2)
	expect(result.failed).to_be(0)
	local calls = app:state("project_scan_calls") :: any
	expect(has(calls, "create:mac:/work/recent:true")).to_be(true)
	expect(has(calls, "create:mac:/work/old:true")).to_be(true)
	expect(has(calls, "create:mac:/work/existing:true")).to_be(false)
	-- Only the existing project (already not offered) and nothing ticked.
	local found = app:state("project_scan_found") :: any
	expect(#found).to_be(1)
	local ticked = app:state("project_scan_selected") :: any
	expect(ticked["/work/recent"]).to_be(nil)
end)

test("a project scan doesn't add a folder left unticked", function()
	local app = open()
	app:command("project_scan.run")
	app:command("project_scan.untick_old")
	app:command("project_scan.import")
	app:frames(5)
	local result = app:state("project_scan_result") :: any
	expect(result.imported).to_be(1)
	local calls = app:state("project_scan_calls") :: any
	expect(has(calls, "create:mac:/work/old:true")).to_be(false)
end)

test("a project scan counts a failure, and keeps it in the list to try again", function()
	local app = open()
	app:command("project_scan.run")
	app:command("project_scan.refuse")
	app:command("project_scan.import")
	app:frames(5)
	local result = app:state("project_scan_result") :: any
	expect(result.imported).to_be(1)
	expect(result.failed).to_be(1)
	local found = app:state("project_scan_found") :: any
	-- The failed one (and the pre-existing project) are still listed.
	expect(#found).to_be(2)
	local ticked = app:state("project_scan_selected") :: any
	expect(ticked["/work/old"]).to_be(true)
end)
