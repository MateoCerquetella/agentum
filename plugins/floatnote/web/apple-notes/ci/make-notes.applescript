-- CI only (apple-notes-mac.yml): notes for apple-notes.js to import, in Notes' default account.
-- osascript make-notes.applescript <png file> <pdf file>
on run argv
	set pngPath to item 1 of argv
	set pdfPath to item 2 of argv
	set pngData to do shell script "base64 < " & quoted form of pngPath & " | tr -d '\\n'"
	tell application "Notes"
		activate
		delay 3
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
			log "frontmost: " & (name of first process whose frontmost is true)
			log "UI elements enabled: " & (UI elements enabled)
			tell process "Notes"
				my focusNotes()
				key code 53 -- Escape any welcome sheet
				delay 1
				click menu bar item "File" of menu bar 1
				delay 0.5
				click menu item "New Note" of menu "File" of menu bar 1
				delay 2
				my focusNotes()
				keystroke "Checklist note"
				key code 36
				my focusNotes()
				click menu bar item "Format" of menu bar 1
				delay 0.5
				click menu item "Checklist" of menu "Format" of menu bar 1
				delay 1
				my focusNotes()
				keystroke "milk"
				key code 36
				keystroke "bread"
				key code 36
				keystroke "eggs"
				delay 1
				my focusNotes()
				key code 126 -- up, to "bread"
				delay 1
				my focusNotes()
				click menu bar item "Format" of menu bar 1
				delay 0.5
				click menu item "Mark as Checked" of menu "Format" of menu bar 1
				delay 2
				my focusNotes()
				key code 125 -- down, so the edit is saved with the cursor elsewhere
			end tell
			log "frontmost after: " & (name of first process whose frontmost is true)
			log "notes after UI: " & (count of notes of f)
		end tell
	on error e
		log "UI scripting failed: " & e
	end try
	delay 5
	tell application "Notes"
		try
			log "Checklist note: " & (body of first note of f whose name is "Checklist note")
		on error e
			log "no Checklist note: " & e
		end try
	end tell
end run

on focusNotes()
	tell application "System Events" to set frontmost of process "Notes" to true
	delay 0.5
end focusNotes
