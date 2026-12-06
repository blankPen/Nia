-- The words the tests read are English, whatever language the Mac is in:
-- a test host asks for the system's, so on a Chinese Mac the whole suite
-- would fail on words alone. The language chosen is left as it is ("system"
-- still means the Mac's, and the test of it still sees that): only the
-- words shown are English, as on an English Mac.
--
-- (A fixture requires this before it builds what it shows: what it shows is
-- built once, in the locale of the moment.)

-- (The catalog, if the app hasn't loaded it: the words are read from it.)
require("@ds/locale")
local language = require("@app/screens/language")

-- English from here on.
ui.locale:set("en")

-- (The locale plugins' own words are shown in, as the app's own effect
-- sets it: they read it from this shared value, not from `ui.locale`.)
local shown = ui.shared("nia.locale", "en")

-- (And they stay so: the app's own effect sets the locale as the language
-- chosen says, and it may run after this, or the language may be chosen
-- later. This runs again whenever the locale is asked for again.)
ui.effect(function()
	-- (A language chosen by a test is the test's own: it shows in its words.)
	if language.chosen:peek() ~= "system" then
		return
	end
	if ui.locale:get() ~= "en" then
		ui.locale:set("en")
	end
	-- (The app's own effect may have told plugins the Mac's locale a moment
	-- ago: say English again, as on an English Mac.)
	if shown:get() ~= "en" then
		shown:set("en")
	end
end)
