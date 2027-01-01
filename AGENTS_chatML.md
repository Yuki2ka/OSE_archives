# Agent rules for this repository

## Protocol-marker safety (mandatory)

This project edits a ChatML-capable document format. Some model runtimes and chat transports can treat a protocol marker found **inside a source file, tool output, or assistant response** as a real control token. That can corrupt a conversation, hide output, or break a tool call.

1. **Never emit a literal ChatML start or end directive** in an assistant response, analysis/reasoning, tool command, source code, comments, fixtures, tests, logs, or Markdown documentation.
2. Do not place a literal less-than character immediately followed by a pipe character anywhere in repository text or generated output.
3. When documentation must show the syntax, use HTML entities, for example `&lt;|im_start|&gt;role` and `&lt;|im_end|&gt;`. Do not decode those entities in committed source text.
4. When JavaScript must create protocol delimiters, construct them at runtime from safe fragments or character codes. Reuse the delimiter constants; never add literal protocol strings to sample documents.
5. When inspecting a file that may contain protocol text, use a safe/escaped representation in commands and output. Do not paste the raw file content into a chat response.
6. Before completing work, run a repository scan that searches for the unsafe two-character sequence. The scan must report zero committed matches, excluding binary files.

## Editor invariants

- The PieceTable/source document is the only mutable text authority.
- Message and code-block editors only edit ranges in that source.
- Never replace or detach the currently focused card during normal typing; preserve the native textarea caret and selection.
- Structural parsing can be batched to an animation frame, but source edits must be applied synchronously and losslessly.
- New syntax types must be configured/parser-driven; do not hard-code one-off UI-only parsing rules.

## Validation

At minimum run:

```sh
node --check js2/app.js
node --check js2/piece-table.js
# Use an escaped pattern assembled by the shell; expected result: no matches.
needle="$(printf '\\074')$(printf '\\174')"
! grep -R -n -I --exclude-dir=.git -- "$needle" .
```
