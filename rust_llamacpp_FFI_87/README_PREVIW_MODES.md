all preview modes operates on single source text, but show different view representation - text as markdown, blocks (only code blocks), chatML - same as we send to LLM. All modes should be in sync always by design.
The source of truth is active selected input or editor. All inactive gray out but update in reasonable speed like 1 second. LLM stream make stream target active, but LLM stream into chatML but not in block editor, so if both editor and chatML opened - it should not cause any problems.
user cant write in preview, chatML or linked editors while inference. But user can write to editor that is not included.
preview should keep code fold/unfold and cursor position after active/inactive change - same as any text editor (like notepad++) works after code insert or remove (it does not reset collapsed blocks, does not set cursor to start or and of file, ect).

chatML spawn toolboxes near role tags to easy switch role or delete, reorder messages
text markdown - has same toolboxes + boxes for code blocks that connect them to real files if such files found
