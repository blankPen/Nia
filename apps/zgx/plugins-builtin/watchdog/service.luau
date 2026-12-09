-- Watchdog's service: run by Nia's engine on each device that allowed
-- it, with no window open.
--
-- It watches every chat's turn. A turn that runs long is asked, quietly,
-- how far it has got: the question goes into the running turn as a steer
-- (mode = "steer"), and nothing is said about it — the chat simply answers
-- in the conversation. Only when a chat stays silent after that question
-- is it reported, once per turn, as a notification.
--
-- The thresholds are the plugin's own settings (Nia → Settings → Plugins
-- → Watchdog). A service cannot read them, so the window hands them
-- over through "configure"; until it does, the defaults below stand.
--
-- The words are the plugin's own too, and in the language Nia is in: a
-- service cannot read the locale either, so the window hands the texts
-- over with the thresholds. "{n}" stands for the minutes.
--
-- What it cannot see: a tool call. A chat running one long command looks
-- the same here as a chat that has stopped, so the report says "may be
-- stuck" rather than anything stronger.

local nia = require("./nia")("watchdog")

-- Seconds. The window hands the settings over in seconds too (its
-- settings are in minutes).
local quiet = 600
local stuck = 600
local nudges = 3

-- The texts, in the language Nia is in (the window sends them).
local words = {
	title = "The chat may be stuck",
	body = "This chat has been silent for {n} minutes (after being asked how far it had got).",
	ask = "It has been {n} minutes. Please report in a sentence or two how far you have got: what you are doing, where you are stuck, what is left. If all is well, carry on.",
}

-- One chat's turn: when it started, when it was last asked, how often it
-- has been asked, whether it has been reported, and whether it is waiting
-- for an answer (a chat waiting for you is not a chat that is stuck).
local turns: { [string]: any } = {}

-- The window hands the settings and the texts over.
nia.serve("configure", function(args)
	if type(args.quiet) == "number" then
		quiet = math.max(1, math.floor(args.quiet))
	end
	if type(args.stuck) == "number" then
		stuck = math.max(1, math.floor(args.stuck))
	end
	if type(args.nudges) == "number" then
		nudges = math.max(0, math.floor(args.nudges))
	end
	if type(args.words) == "table" then
		for key, value in args.words do
			if type(value) == "string" and value ~= "" then
				words[key] = value
			end
		end
	end
	return { quiet = quiet, stuck = stuck, nudges = nudges, title = words.title }
end, { safe = true })

local function started_now()
	return { started = os.time(), nudged = nil, asked = 0, reported = false, waiting = false }
end

nia.on("turn.started", function(e)
	turns[e.chat] = started_now()
end)

-- The turn is over: whatever it was doing, it is not stuck any more.
nia.on("turn.finished", function(e)
	turns[e.chat] = nil
end)
nia.on("turn.errored", function(e)
	turns[e.chat] = nil
end)

-- A chat that asks you something is waiting for you, not stuck.
nia.on("chat.awaiting_input", function(e)
	local turn = turns[e.chat]
	if turn then
		turn.waiting = true
	end
end)
nia.on("chat.input_answered", function(e)
	local turn = turns[e.chat]
	if turn then
		turn.waiting = false
		-- It starts over: the answer may send it off for a long while.
		turn.started = os.time()
		turn.nudged = nil
		turn.asked = 0
	end
end)

-- How long a chat has been quiet: since it was last asked, or since it
-- started when it has not been asked yet.
local function quiet_for(turn, now): number
	if turn.nudged then
		return now - turn.nudged
	end
	return now - turn.started
end

-- "{n}" stands for the minutes.
local function fill(text: string, minutes: number): string
	return (text:gsub("{n}", tostring(minutes)))
end

local function question(minutes: number): string
	return fill(words.ask, minutes)
end

nia.every(30, function()
	local now = os.time()
	for chat, turn in turns do
		if not turn.waiting then
			local silent = quiet_for(turn, now)

			-- Asked before, still silent: report it. Once per turn.
			if turn.nudged and silent >= stuck and not turn.reported then
				turn.reported = true
				nia.notify({
					title = words.title,
					body = fill(words.body, math.floor(silent / 60)),
					session = chat,
				})
				nia.emit("stalled", { chat = chat })
			end

			-- Ask how far it has got. Quietly: nothing is notified.
			if silent >= quiet and turn.asked < nudges then
				turn.asked += 1
				turn.nudged = now
				local sent = nia.send_message({
					chat = chat,
					text = question(math.floor((now - turn.started) / 60)),
					mode = "steer",
				}):await()
				if sent and sent.delivery == "run" then
					-- The turn was over after all: the question takes a new
					-- one, and that one is watched from its start.
					turns[chat] = nil
				end
			end
		end
	end
end)
