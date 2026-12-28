/** What the mouse does, beside the table of keys (keytable.ts), for the help ("Keys and
 *  mouse", F1). Only what this build does. `touch` is how a phone says it: left out, the
 *  same words; null, not on a phone (or `mouse` null: only on a phone). */

import type { Part, Who } from "./keytable";

export interface MouseRow {
  mouse: string | null;
  touch?: string | null;
  what: string;
  parts: readonly Part[];
  page?: string;
  who?: Who;
}

export const MOUSE: readonly MouseRow[] = [
  // ---- Everywhere ----
  { mouse: "Click a tab in the top bar", touch: "Tap a tab in the top bar", what: "Go to that screen", parts: ["everywhere"] },
  { mouse: "Click ? in the top bar", touch: "Tap ? in the top bar", what: "Open this help", parts: ["everywhere"] },
  { mouse: "Point at an icon button", touch: null, what: "Its name and its key show", parts: ["everywhere"] },
  { mouse: "Point at ? in the top bar", touch: null, what: "What this page is for", parts: ["everywhere"] },
  { mouse: "Click the shield line in the top bar", touch: "Tap the shield line in the top bar", what: "Open the Safe Bin", parts: ["everywhere"] },
  { mouse: "Click the warning sign in the top bar", touch: "Tap the warning sign in the top bar", what: "Open the Safe Bin: a kept copy was lost, or an item is held to look at; pointing at it says which", parts: ["everywhere"] },
  { mouse: "Click Drives in the top bar", touch: "Tap Drives in the top bar", what: "Open the Drives and shares page; it shows while a USB drive is connected (family see Shares there while there is only a Windows share; the owner also has More > Drives and shares)", parts: ["everywhere"] },
  { mouse: "Click … in a long path", touch: "Tap … in a long path", what: "Show the folders in between; pick one to go there", parts: ["everywhere"] },
  { mouse: "Click a folder in a path", touch: "Tap a folder in a path", what: "Go to that folder", parts: ["everywhere"] },
  { mouse: "Click Try again", touch: "Tap Try again", what: "Ask again, after something could not be read", parts: ["everywhere"] },
  { mouse: "Click the door at the right of the top bar", touch: "Tap the door at the right of the top bar", what: "Log out", parts: ["everywhere"] },

  // ---- Folders ----
  { mouse: "Click a folder in the tree or the list", touch: "Tap a folder in the tree or the list", what: "Open it, and see on the right why it has its mark", parts: ["folders"] },
  { mouse: "Click the arrow before a folder", touch: "Tap the arrow before a folder", what: "Show or hide the folders inside, without opening it", parts: ["folders"] },
  { mouse: "Click a file", touch: "Tap a file", what: "Show it on the right, with its preview", parts: ["folders"] },
  { mouse: "Click All, To decide, Copies or Only here", touch: "Tap All, To decide, Copies or Only here", what: "Show only those folders in the tree", parts: ["folders"] },
  { mouse: "Click the sort button above the tree", touch: "Tap the sort button above the tree", what: "Sort by the size of the copies, or by name", parts: ["folders"] },
  { mouse: "Click the magnifier above the tree", touch: "Tap the magnifier above the tree", what: "Find a folder or a file by its name", parts: ["folders"], who: "whole" },
  { mouse: "Click a drive or a share below the tree", touch: "Tap a drive or a share below the tree", what: "Look at its folders and files; on a drive with changes allowed (More > Drives and shares) the bar below changes them too; a Windows share is only read", parts: ["folders"], who: "changes" },
  { mouse: "Drag a drive's or a share's row onto a folder of the Archive", touch: null, what: "Copy to Archive opens with that folder and what you dragged; nothing is copied until you press Copy", parts: ["folders", "panels"], who: "owner" },
  { mouse: "Point at a greyed button on a drive", touch: null, what: "Says why: allow changes on this drive first, or its format can only be read", parts: ["folders", "panels"], who: "owner" },
  { mouse: "Click Decide", touch: "Tap Decide", what: "See what would change if it were the Main folder; nothing moves", parts: ["folders"], who: "own" },
  { mouse: "Click Merge with another folder…, then a folder", touch: "Tap Merge with another folder…, then a folder", what: "Compare the two and see the Plan of a merge", parts: ["folders"], who: "own" },
  { mouse: "Ctrl+click a folder in the tree", touch: null, what: "The same, in one step: compare it with the folder that is open", parts: ["folders"], who: "own" },
  { mouse: "Click Next: decide …", touch: "Tap Next: decide …", what: "Go to the next folder to decide", parts: ["folders"], who: "changes" },
  { mouse: "Click Move … to the Safe Bin…", touch: "Tap Move … to the Safe Bin…", what: "See the Plan first; nothing moves until you press its button", parts: ["folders"], who: "own" },
  { mouse: "Click See both side by side", touch: "Tap See both side by side", what: "Open the copy and its Main folder in Two panels", parts: ["folders"], who: "whole" },

  { mouse: "Click New folder or New file in the bar below", touch: "Tap New folder or New file in the bar below", what: "Make one in the folder shown; you type its name", parts: ["folders"], who: "own" },
  { mouse: "Click Rename… in the bar below", touch: "Tap Rename… in the bar below", what: "Rename what is ticked; with nothing ticked, the file shown on the right, else the folder shown", parts: ["folders"], who: "own" },
  { mouse: "Click Copy… in the bar below", touch: "Tap Copy… in the bar below", what: "Pick the folder and see the Plan. When a name is taken there you choose: keep both (the new one arrives as name (2)), or leave it out. A big copy runs as a job you can watch and stop; Undo takes it back", parts: ["folders", "panels"], who: "own" },
  { mouse: "Click Rename many… in the bar below (two or more ticked)", touch: "Tap Rename many… in the bar below (two or more ticked)", what: "Make new names from one rule: find and replace, a number, or capitals. You see every new name first; they are done as one action with one line in History, and a refusal names what is in the way", parts: ["folders", "panels"], who: "own" },
  { mouse: "Click Move… in the bar below", touch: "Tap Move… in the bar below", what: "Pick the folder it goes into and see the Plan; nothing moves until you press its button", parts: ["folders"], who: "own" },
  { mouse: "Click Make Main folder or Remove Main folder on the right", touch: "Tap Make Main folder or Remove Main folder on the right", what: "Make the folder shown a Main folder, or take that back; you see what changes first, nothing moves, and Undo puts it back", parts: ["folders"], who: "own" },
  { mouse: "Click Delete… in the bar below", touch: "Tap Delete… in the bar below", what: "See the Plan of what goes to the Safe Bin, what keeps a copy and where, and what is an only copy (only the owner can delete one); nothing moves until you press its button", parts: ["folders", "panels"], who: "own" },
  { mouse: "Click Upload… in the bar below", touch: "Tap Upload… in the bar below", what: "Send files or a folder from this device into the folder shown; you see the Plan first, and nothing is sent before its button", parts: ["folders", "panels"], who: "own" },
  { mouse: "Drop files or a folder from the computer on a list", touch: null, what: "Upload opens with them, for the folder shown (in Two panels, the panel you drop on); nothing is sent before its button", parts: ["folders", "panels"], who: "own" },
  { mouse: "Click Download zip in the bar below (something ticked)", touch: "Tap Download zip in the bar below (something ticked)", what: "Save what is ticked, whole folders too, as one zip file on this device", parts: ["folders", "panels"] },
  { mouse: "Click Merge folders… in the bar below (two or more folders ticked)", touch: "Tap Merge folders… in the bar below (two or more folders ticked)", what: "Join the ticked folders into one of them: you choose which stays, and see the Plan first", parts: ["folders", "panels"], who: "changes" },
  { mouse: "Click Paste or × beside what was cut or copied", touch: "Tap Paste or × beside what was cut or copied", what: "Paste opens the Copy or Move dialog into the folder shown, and nothing happens before its button; × forgets what was cut or copied", parts: ["folders", "panels"], who: "own" },
  { mouse: "Drag a row onto a folder in a list, the tree, or the other panel", touch: null, what: "Open the Copy dialog for it and that folder; hold Shift to open Move instead. A ticked row takes every ticked row with it. From a Windows share it opens Copy to Archive with that folder instead. The dialog always shows first, and nothing happens until you press its button", parts: ["folders", "panels"], who: "own" },
  { mouse: "Click Undo in the bar below", touch: "Tap Undo in the bar below", what: "Put the last action back: a rename or a move goes back, something new goes to the Safe Bin", parts: ["folders", "panels"], who: "changes" },
  { mouse: "Click Put back beside the last action's words", touch: "Tap Put back beside the last action's words", what: "After a delete: bring back everything it moved to the Safe Bin", parts: ["folders", "panels"], who: "changes" },

  { mouse: "Right-click a row or a folder in the tree", touch: "Tap the … at the end of a row (Two panels), or press and hold a row", what: "Open the row menu: the same actions as the bar below, on what is ticked when the row is ticked, else on that row. An action that cannot act is grey and says why. Shift+right-click keeps the browser's own menu", parts: ["folders", "panels"] },

  // ---- Two panels ----
  { mouse: "Click a row", touch: "Tap a row", what: "Put the cursor on it", parts: ["panels"] },
  { mouse: "Double-click a row", touch: null, what: "Open the folder; on a file with copies, show where this copy lives", parts: ["panels"] },
  { mouse: "Click the tick box on a row", touch: "Tap the tick box on a row", what: "Tick the row, or untick it; a box ticked for part of a folder ticks all of it, and the next click unticks it", parts: ["panels", "folders"] },
  { mouse: "Click Tick all", touch: "Tap Tick all", what: "Tick everything in the folder shown; with a name typed or Only here, every row shown", parts: ["panels", "folders"] },
  { mouse: "Click Put back in the bar below", touch: "Tap Put back in the bar below", what: "In a Safe Bin: put back what is ticked, by the Safe Bin's own rules", parts: ["panels"], who: "changes" },
  { mouse: "Click Delete for good… in the bar below", touch: "Tap Delete for good… in the bar below", what: "In a Safe Bin: delete the one ticked item for good; it asks you to type a confirmation", parts: ["panels"], who: "owner" },
  { mouse: "Click Copy to Archive… in the bar below", touch: "Tap Copy to Archive… in the bar below", what: "On a drive or a Windows share: make a Plan to copy just what is ticked", parts: ["panels", "folders"], who: "changes" },
  { mouse: "Click Move…, Rename…, New folder or New file in the bar below", touch: "Tap Move…, Rename…, New folder or New file in the bar below", what: "As their keys do: on what is ticked, else on the row you are on; a move goes to the other side", parts: ["panels"], who: "owner" },
  { mouse: "Click Name, Size or Modified above the list", touch: "Tap Name, Size or Modified above the list", what: "Sort by it, folders first; again to reverse", parts: ["panels"] },
  { mouse: "Click List, Tree, Details, Copies or Preview", touch: "Tap List, Tree, Details, Copies or Preview", what: "Change what the panel shows", parts: ["panels"] },
  { mouse: "Choose in the picker at the top of a panel", touch: "Tap the picker at the top of a panel", what: "Show the Archive, a drive, a Windows share or a Safe Bin there", parts: ["panels"] },
  { mouse: "Click ×2 (the number of copies) on a row", touch: "Tap ×2 (the number of copies) on a row", what: "Show every copy in the other panel", parts: ["panels"] },
  { mouse: "Click Where on a row", touch: "Tap the eye on a row", what: "Show where this copy lives", parts: ["panels"] },
  { mouse: "Click a folder in a panel's tree", touch: "Tap a folder in a panel's tree", what: "Open it in the other panel", parts: ["panels"] },
  { mouse: "Click in a panel", touch: null, what: "Make it the active side; the keys act there", parts: ["panels"] },
  { mouse: null, touch: "Tap a dot above the panels", what: "Show the other panel", parts: ["panels"] },
  { mouse: "Click the magnifier on the middle rail", touch: "Tap the magnifier between the panels", what: "Commands and names", parts: ["panels"] },
  { mouse: "Click Swap sides on the middle rail", touch: "Tap Swap sides between the panels", what: "Swap sides", parts: ["panels"] },
  { mouse: "Click Same folder both sides on the middle rail", touch: "Tap Same folder both sides between the panels", what: "Open this side's folder on the other side too", parts: ["panels"] },
  { mouse: "Click Merge on the middle rail", touch: "Tap Merge between the panels", what: "Join this side's folder into the one opposite; you see the Plan first", parts: ["panels"], who: "changes" },
  { mouse: "Click ? on the middle rail", touch: "Tap ? between the panels", what: "What the badges and words of the panels mean", parts: ["panels"] },
  { mouse: "Click a command or a name in Commands and names", touch: "Tap a command or a name in Commands and names", what: "Run it, or open it", parts: ["panels", "folders"] },
  { mouse: "Click Unselect all (the × in the top bar, or in the bar below)", touch: "Tap Unselect all in the bar below", what: "Unselect all: untick everything that is ticked", parts: ["panels", "folders"] },
  { mouse: "Click Hide Safe Bin folders (the bin) in the top bar", touch: "Tap Hide Safe Bin folders (the bin) in the top bar", what: "Hide the folders and files that wait in the Safe Bin, or show them again; only this screen changes", parts: ["panels", "folders"] },
  { mouse: "Drag the line between two sections", touch: null, what: "Make one wider and the other narrower (only where all sit side by side)", parts: ["folders"] },
  { mouse: "Double-click the line between two sections", touch: null, what: "Give that section its first width again", parts: ["folders"] },
  { mouse: "Click Panel on the right (the i) in the top bar", touch: null, what: "Hide the panel on the right, so the tree and the list get its room; again to show it", parts: ["folders"] },

  // ---- Preview ----
  { mouse: "Click the picture", touch: "Tap the picture", what: "Real size, or fit to the pane again", parts: ["preview"] },
  { mouse: "Click play on a video or a sound", touch: "Tap play on a video or a sound", what: "Play it; nothing plays by itself", parts: ["preview"] },
  { mouse: "Click Open in a new tab", touch: "Tap Open in a new tab", what: "Open the file in a tab of its own", parts: ["preview"] },
  { mouse: "Click Download", touch: "Tap Download", what: "Save a copy of the file on this device", parts: ["preview"] },

  // ---- Plan ----
  { mouse: "Click Only what is Sure, or Sure and Probably", touch: "Tap Only what is Sure, or Sure and Probably", what: "Choose what the Plan holds", parts: ["plan"] },
  { mouse: "Click Please check or Both stay", touch: "Tap Please check or Both stay", what: "See the findings that stay", parts: ["plan"] },
  { mouse: "Click Move … to the Safe Bin…", touch: "Tap Move … to the Safe Bin…", what: "See what goes first; nothing moves until you confirm", parts: ["plan"] },
  { mouse: "Click Show on a row", touch: "Tap Show on a row", what: "Open that finding", parts: ["plan"] },
  { mouse: "Click Back or Next", touch: "Tap Back or Next", what: "The page before, or the next page", parts: ["plan", "safebin"] },

  // ---- Safe Bin ----
  { mouse: "Click the shield line", touch: "Tap the shield line", what: "Show or hide what it is based on", parts: ["safebin"] },
  { mouse: "Click Put back on a row", touch: "Tap Put back on a row", what: "Put it back where it was", parts: ["safebin"], who: "changes" },
  { mouse: "Click Put back all of these", touch: "Tap Put back all of these", what: "Put back everything that went at that time", parts: ["safebin"], who: "changes" },
  { mouse: "Click Show me the kept one", touch: "Tap Show me the kept one", what: "Open the copy that was kept", parts: ["safebin"], who: "changes" },
  { mouse: "Click Delete now on a row", touch: "Tap Delete now on a row", what: "Delete it for good; it asks you to type a confirmation", parts: ["safebin"], who: "owner" },
  { mouse: "Click Empty this drive's Safe Bin…", touch: "Tap Empty this drive's Safe Bin…", what: "Delete everything in that drive's own Safe Bin for good; it asks you to type a confirmation. With changes not allowed on the drive it is greyed, and says why", parts: ["safebin"], who: "owner" },

  // ---- Drives ----
  { mouse: "Click a drive or a share in the list", touch: "Tap a drive or a share in the list", what: "Choose it; its facts and buttons show", parts: ["drives"] },
  { mouse: "Click Add a Windows share…", touch: "Tap Add a Windows share…", what: "Add a shared folder of another computer at home, read-only: its name, the computer, the share, the user and the password", parts: ["drives"], who: "owner" },
  { mouse: "Click Connect or Disconnect", touch: "Tap Connect or Disconnect", what: "Open a Windows share again, or close it on the server; its password is kept", parts: ["drives"], who: "owner" },
  { mouse: "Click Forget…", touch: "Tap Forget…", what: "Take a Windows share out of TidyDrive and delete its password on the server; nothing on it changes", parts: ["drives"], who: "owner" },
  { mouse: "Click ? beside Decided by", touch: "Tap ? beside Decided by", what: "Say what size alone, quick check and full fingerprint mean", parts: ["drives"] },
  { mouse: "Click Scan", touch: "Tap Scan", what: "Read the drive and find what the Archive lacks", parts: ["drives"], who: "changes" },
  { mouse: "Click Copy to Archive", touch: "Tap Copy to Archive", what: "Make a Plan of what would be copied; nothing is copied until you press Copy", parts: ["drives"], who: "changes" },
  { mouse: "Click Look inside", touch: "Tap Look inside", what: "See the drive's folders, and where the Archive has each file", parts: ["drives"], who: "changes" },
  { mouse: "Click Change beside To:", touch: "Tap Change beside To:", what: "Pick the folder the copy goes into; a new folder is only a name until the copy starts", parts: ["drives"], who: "changes" },
  { mouse: "Click Same folder as last time", touch: "Tap Same folder as last time", what: "Copy into the folder picked for this drive last time", parts: ["drives"], who: "changes" },
  { mouse: "Click Choose… beside What:", touch: "Tap Choose… beside What:", what: "Tick the folders and files of the drive or share to copy", parts: ["drives"], who: "changes" },
  { mouse: "Click Everything beside What:", touch: "Tap Everything beside What:", what: "Copy everything on the drive or share again, not only what was chosen", parts: ["drives"], who: "changes" },
  { mouse: "Click Tick all or Tick none in Choose…", touch: "Tap Tick all or Tick none in Choose…", what: "Tick every folder and file of the drive or share, or none", parts: ["drives"], who: "changes" },
  { mouse: "Click a list below a finished copy", touch: "Tap a list below a finished copy", what: "Save the list of copied files, of files the Archive had already, or of files not copied", parts: ["drives"], who: "changes" },
  { mouse: "Click Stop", touch: "Tap Stop", what: "Stop the scan or the copy", parts: ["drives"], who: "changes" },
  { mouse: "Click Allow changes", touch: "Tap Allow changes", what: "Let TidyDrive change this USB drive, or make it read-only again", parts: ["drives"], who: "owner" },
  { mouse: "Click Eject", touch: "Tap Eject", what: "Remove the drive safely", parts: ["drives"], who: "changes" },

  // ---- History ----
  { mouse: "Click a line", touch: "Tap a line", what: "Show the whole line, or fold it again", parts: ["history"] },
  { mouse: "Click Put back on a line", touch: "Tap Put back on a line", what: "Put back everything that clean-up moved", parts: ["history"], who: "changes" },
  { mouse: "Click Undo merge on a line", touch: "Tap Undo merge on a line", what: "Rename back, then put back the folder that went to the Safe Bin", parts: ["history"], who: "changes" },
  { mouse: "Click Undo on a line", touch: "Tap Undo on a line", what: "Take that action back (new folder or file, rename, move, copy, upload), while nothing changed since; a greyed Undo says why not", parts: ["history"], who: "changes" },
  { mouse: "Click Older lines", touch: "Tap Older lines", what: "Show the lines before", parts: ["history"] },

  // ---- Dialogs ----
  { mouse: "Click Cancel, Close or Not now", touch: "Tap Cancel, Close or Not now", what: "Close the dialog; nothing is done", parts: ["dialogs"] },
  { mouse: "Click the dialog's main button", touch: "Tap the dialog's main button", what: "Do what it says; this is the step that changes something", parts: ["dialogs"] },
  { mouse: "Click outside Commands and names", touch: "Tap outside Commands and names", what: "Close it", parts: ["dialogs"] },
  { mouse: "Click Change… in a move", touch: "Tap Change… in a move", what: "Pick another folder for it to go into; a new Plan is made", parts: ["dialogs"], who: "own" },
  { mouse: "Click the two arrows in a merge", touch: "Tap the two arrows in a merge", what: "Switch which folder stays", parts: ["dialogs"], who: "changes" },

  // ---- More pages ----
  { mouse: "Click a page in More", touch: "Tap a page in More", what: "Open it", parts: ["more"], page: "More" },
  { mouse: "Click Scan now, Pause now or Resume", touch: "Tap Scan now, Pause now or Resume", what: "Start, pause or go on with the scan", parts: ["more"], page: "Overview" },
  { mouse: "Click Protect on a copy", touch: "Tap Protect on a copy", what: "Never suggest removing that copy", parts: ["more"], page: "A finding" },
  { mouse: "Click Remove protect… on a protected copy", touch: "Tap Remove protect… on a protected copy", what: "Remove its Protect mark (it asks first, and shows what the mark covers)", parts: ["more"], page: "A finding", who: "owner" },
  { mouse: "Click Remove protect… beside what protects it", touch: "Tap Remove protect… beside what protects it", what: "On the folder that is shown (Two panels: in Details): remove its Protect mark (it asks first)", parts: ["folders", "panels"], who: "owner" },
  { mouse: "Click Tree, List or Icons", touch: "Tap Tree, List or Icons", what: "Show the marks as a tree of their folders, a list or icons; it is kept for the next time", parts: ["more"], page: "Protected" },
  { mouse: "Click the copy button", touch: "Tap the copy button", what: "Copy the path, the link or the command beside it", parts: ["more"], page: "A finding, People, Spot-check" },
  { mouse: "Click OK or Wrong on a row", touch: "Tap OK or Wrong on a row", what: "Mark the finding checked by hand", parts: ["more"], page: "Spot-check" },
  { mouse: "Click the copy you would keep", touch: "Tap the copy you would keep", what: "Pick it", parts: ["more"], page: "Trust test" },
  { mouse: "Click Remove on a row", touch: "Tap Remove on a row", what: "Remove the mark (it asks first)", parts: ["more"], page: "Protected, Leave alone" },
  { mouse: "Fill in Immich's address and key, then Save and Test", touch: "Fill in Immich's address and key, then tap Save and Test", what: "Join TidyDrive to Immich with a key that can only read; Test says what answered", parts: ["more"], page: "Immich", who: "owner" },
  { mouse: "Click Read the album", touch: "Tap Read the album", what: "List the photos of Immich's 'To delete' album found in the Archive, and those left alone with why; nothing moves", parts: ["more"], page: "Immich", who: "owner" },
  { mouse: "Untick what stays, then click Delete … to the Safe Bin…", touch: "Untick what stays, then tap Delete … to the Safe Bin…", what: "See the Delete Plan first; nothing moves until you press its button", parts: ["more"], page: "Immich", who: "owner" },
  { mouse: "Click Forget Immich…", touch: "Tap Forget Immich…", what: "Remove TidyDrive's copy of the address and key (it asks first)", parts: ["more"], page: "Immich", who: "owner" },
  { mouse: "Click Stop on a job", touch: "Tap Stop on a job", what: "A waiting job stops at once; a running one stops after the file (a copy) or the thing (a move, a delete) it is on. What was done stays: Undo takes a copy or a move back, Put back brings a delete back", parts: ["more"], page: "Jobs", who: "changes" },
  { mouse: "Click Show what it did on a job", touch: "Tap Show what it did on a job", what: "List what was copied and what was left out, and why", parts: ["more"], page: "Jobs", who: "changes" },
  { mouse: "Click Safe Bin · Put back on a delete job", touch: "Tap Safe Bin · Put back on a delete job", what: "Open the Safe Bin, to put back what the job moved there", parts: ["more"], page: "Jobs", who: "changes" },
  { mouse: "Click Older jobs", touch: "Tap Older jobs", what: "Show the jobs that ended earlier", parts: ["more"], page: "Jobs", who: "changes" },
  { mouse: "Click List of copied files or List of files left out", touch: "Tap List of copied files or List of files left out", what: "Save the list as a CSV file, to open in a spreadsheet", parts: ["more"], page: "Jobs", who: "changes" },
  { mouse: "Click Undo on a job", touch: "Tap Undo on a job", what: "Take back what the copy made, or move back what the move moved; greyed with the reason when it can no longer be undone", parts: ["more"], page: "Jobs", who: "changes" },
];
