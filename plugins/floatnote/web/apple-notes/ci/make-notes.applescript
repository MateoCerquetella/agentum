-- CI only (apple-notes-mac.yml): notes for apple-notes.js to import, in Notes' default account.
-- osascript make-notes.applescript <png file> <pdf file>
on run argv
	set pngPath to item 1 of argv
	set pdfPath to item 2 of argv
	set pngData to do shell script "base64 < " & quoted form of pngPath & " | tr -d '\\n'"
	tell application "Notes" to activate
	delay 3
	try
		tell application "System Events"
			tell process "Notes"
				if exists button "Continue" of window 1 then click button "Continue" of window 1
			end tell
		end tell
	end try
	delay 1
	tell application "Notes"
		set f to default folder of default account
		log "account: " & (name of default account) & ", folder: " & (name of f)
		make new note at f with properties {body:"<div><h1>Plain note</h1></div><div>Just text, and a second line.</div>"}
		make new note at f with properties {body:"<div><h1>Formatted note</h1></div><div>Some <b>bold</b>, <i>italic</i>, <u>underlined</u> and <strike>struck</strike> text, and <a href=\"https://example.com/\">a link</a>.</div><ul><li>bullet one</li><li>bullet two</li></ul><ol><li>first</li><li>second</li></ol>"}
		make new note at f with properties {body:"<div><h1>Table note</h1></div><div><table><tr><td>Fruit</td><td>Count</td></tr><tr><td>Apples</td><td>3</td></tr></table></div><div>After the table.</div>"}
		make new note at f with properties {body:"<div><h1>Image note</h1></div><div><img src=\"data:image/png;base64," & pngData & "\"></div><div>Below the image.</div>"}
		set n to make new note at f with properties {body:"<div><h1>PDF note</h1></div><div>The PDF is attached.</div>"}
		make new attachment at end of attachments of n with data (POSIX file pdfPath)
	end tell
	-- A checklist, typed as a person would: Notes' scripting can't make one. On a fresh runner System
	-- Settings opens a sign-in window over everything; the workflow kills it while this runs too.
	try
		tell application "System Settings" to quit
	end try
	delay 1
	tell application "Notes" to activate
	delay 2
	try
		tell application "System Events"
			set frontmost of process "Notes" to true
			delay 1
			try
				tell process "Notes"
					if exists button "Continue" of window 1 then click button "Continue" of window 1
				end tell
			end try
			delay 1
			log "frontmost: " & (name of first process whose frontmost is true)
			keystroke "n" using command down
			delay 4
			set frontmost of process "Notes" to true
			delay 1
			keystroke "Checklist note"
			delay 0.5
			key code 36
			delay 1
			set frontmost of process "Notes" to true
			tell process "Notes"
				click menu bar item "Format" of menu bar 1
				delay 0.5
				click menu item "Checklist" of menu "Format" of menu bar 1
			end tell
			delay 1
			set frontmost of process "Notes" to true
			delay 0.5
			keystroke "milk"
			delay 0.5
			key code 36
			delay 0.5
			keystroke "bread"
			delay 0.5
			key code 36
			delay 0.5
			keystroke "eggs"
			delay 1
			set frontmost of process "Notes" to true
			delay 0.5
			key code 126 -- up, to "bread"
			delay 1
			set frontmost of process "Notes" to true
			delay 0.5
			tell process "Notes"
				click menu bar item "Format" of menu bar 1
				delay 0.5
				click menu item "Mark as Checked" of menu "Format" of menu bar 1
			end tell
			delay 2
			set frontmost of process "Notes" to true
			delay 0.5
			key code 125 -- down, so the edit is saved with the cursor elsewhere
			log "frontmost after: " & (name of first process whose frontmost is true)
		end tell
	on error e
		log "UI scripting failed: " & e
	end try
	delay 5
	tell application "Notes"
		try
			log "notes count: " & (count of notes of default folder of default account)
		end try
		try
			log "Checklist note: " & (body of first note of f whose name is "Checklist note")
		on error e
			log "no Checklist note: " & e
		end try
	end tell
end run

