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
	-- A checklist, typed as a person would: Notes' scripting can't make one.
	tell application "Notes" to activate
	delay 2
	tell application "System Events"
		tell process "Notes"
			set frontmost to true
			key code 53 -- Escape any welcome sheet
			delay 1
			keystroke "n" using command down
			delay 2
			keystroke "Checklist note"
			key code 36
			keystroke "l" using {command down, shift down}
			delay 1
			keystroke "milk"
			key code 36
			keystroke "bread"
			key code 36
			keystroke "eggs"
			delay 1
			key code 126 -- up, to "bread"
			delay 1
			keystroke "u" using {command down, shift down} -- Format > Mark as Checked
			delay 2
			try
				set formatItems to name of every menu item of menu "Format" of menu bar 1
				log "Format menu: " & (formatItems as text)
			end try
		end tell
	end tell
	delay 3
end run
