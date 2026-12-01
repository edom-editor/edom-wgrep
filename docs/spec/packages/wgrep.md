# The wgrep package

The package `wgrep` (`packages/wgrep`) makes an exported list of places (an exported search,
line picker, xref or diagnostics list) editable and writes the edits back to the files, as
Emacs's wgrep does for a grep buffer (PICK-0014 in `docs/design/decisions/pickers.md`).

## 1. Scope

In scope: turning an export of places into an editable buffer with guarded prefixes;
counting, applying, discarding and marking edits; the conflict check against the files;
the mode-line job and the refusal to re-run the search while edits are pending.

Not in scope: making the export (`C-c C-e`, `C-. E`), its header and prefix format, `RET`
on a line and `g r` (the core's export, PICK-0014); the `read-only` text property's
editing rules (the core's).

## 2. Terms

- **Export**: a buffer the core made from a prompt's candidates, line 0 a header, then one
  line per place, `PREFIX TEXT` where PREFIX is `file:line:` (or `line:` for a line of a
  buffer) of `place.prefix` characters.
- **Place**: an `ExportedPlace`: `file` (a path, or none for a buffer's line), `buffer`,
  `line` (0-based line in the target), `entry` (the export's number for it), `prefix`
  (characters).
- **Editable export**: an export this package took (R1).
- **Original**: a line's text when it was exported, or when its edit was last applied.
- **Changed line**: a line not yet removed whose text differs from its original, or that is
  marked for deletion.
- **Target**: the buffer an edit goes to: the buffer visiting the place's file, else the
  file visited anew, or the place's buffer when it has no file.

## 3. Interface

Manifest: `wgrep`, on by default; paths: "the files of the lines of an export whose edits
are applied"; no programs, settings or dependencies.

| Command | Effect | Keys |
|---|---|---|
| `wgrep-finish-edit` | `external` | `C-c C-c` in `wgrep`; `Z Z` in `wgrep/normal` |
| `wgrep-abort-changes` | `reversible` | `C-c C-k` in `wgrep`; `Z Q` in `wgrep/normal` |
| `wgrep-mark-deletion` | `local` | `C-c C-d` in `wgrep` |

Layers: `wgrep` (every input state) and `wgrep/normal` (evil's normal state), both at
`NODE_PRECEDENCE`; `wgrep-mode-map` is an alias of `wgrep`. The layers apply in a buffer iff
it is an editable export (`FocusLayer` service).

Faces: `wgrep-delete` (inherits `diff-removed`): a line whose file line will be deleted;
`wgrep-conflict` (background tint, light `#FFB8B8`, dark `#7A1F1F`): a line skipped
because its file line changed. Marks are ranges of owner `wgrep`.

Hooks used: `AfterExport` (take the export), `KillBuffer` (forget it).
Services provided: `ExportBusy`, `FocusLayer`, `BufferJob`.

No functions of the registry: wgrep's interface for its users is its commands; its other
functions (`wgrep-setup` and those its adapters define) make a search buffer editable,
which here is the core's export and R1, so none of them has a counterpart to export (step
11 of edom's package model, edom decision 0184).

### wgrep's options and hooks

The audit of step 11 of edom's package model (2026-11-30): each user option and hook of
wgrep (`wgrep.el`, as its README and docstrings describe them), and what this package does
about it. **Provided** names edom's equivalent; **hard-coded** says what the package does
instead, on purpose; **out** says why there is nothing. The package has no settings, so no
upstream option is an alias (edom design §8.7).

| Option or hook | Status | What edom does, or why not |
|---|---|---|
| `wgrep-enable-key` | hard-coded | there is no key to start editing: every export of places is taken when it is made (R1) |
| `wgrep-auto-save-buffer` | hard-coded | t: each target is saved after its edits (R8, R20), so that all of a finish is on disk or reported |
| `wgrep-change-readonly-file` | out | a target is written only as the file access allows; nothing here overrides a read-only file |
| `wgrep-too-many-file-length` | hard-coded | no limit: every target is found before any is edited (R18), whatever their number |
| `wgrep-setup-hook` | out | the package runs no hook when it takes an export; one is a feature not built |
| `wgrep-delete-face`, `wgrep-reject-face` | provided | faces, not options: `wgrep-delete` and `wgrep-conflict` (section 3); the upstream face names are not aliases |
| `wgrep-face`, `wgrep-file-face`, `wgrep-done-face` | out | an edited line is not drawn apart from the others, nor a line already applied |

Totals: 1 provided, 3 hard-coded, 3 out (rows).

## 4. Behaviour

### Taking an export

- **R1.** On `AfterExport` of a buffer with exported places whose line count is at least
  `1 + places`, the package MUST make the buffer writable and set the `read-only` property,
  outside the undo log, on: the header and the first prefix; each line end with the next
  line's prefix; the text after the last line. Each run's value is the index of the line it
  leads into (−1 for the end). Each line's original is its text between its prefix and its
  line end.
- **R2.** Undo in the export MUST NOT take the guards away.
- **R3.** With the guards, `x` on a prefix and `dd` leave the prefix; `dd` empties the
  line's text; `cc` types after the prefix (the core's `read-only` rules).

### Counting

- **R4.** The number of changed lines MUST be shown as the mode-line job `wgrep: N edited`
  while N > 0, and nothing at N = 0. The count is cached per buffer revision.
- **R5.** While N > 0 the `ExportBusy` service MUST answer
  `N edited line(s) not applied: C-c C-c applies, C-c C-k throws them away`, so the core
  refuses `g r`.

### Finishing

- **R6.** `wgrep-finish-edit` in a buffer that is not an editable export MUST fail with
  `bad-input` `This buffer is not an editable export`. With no changed line it MUST say
  `wgrep: no changes` and write nothing.
- **R7.** Changed lines MUST be grouped by target, file targets ordered by path. For each
  target: every changed line whose target line (0-based `place.line`), without its line
  end, is no longer its original MUST be skipped as a conflict; the rest MUST be applied in
  one transaction (source `user`), from the highest line to the lowest. An edited line
  replaces the target line's text (its line end kept); a line marked for deletion deletes
  the target line with its line end, or, for a last line without one, with the line end
  before it.
- **R8.** A target that visits a file MUST be saved after its transaction.
- **R9.** After a target's edits, the places below an applied edit in the same target MUST
  move by the lines it added (newlines in the new text) or took (−1 for a deletion); the
  core's exported place is told the new line. The prefixes shown are not renumbered.
- **R10.** After all targets: an applied edit's text MUST become the line's original; an
  applied deletion MUST remove the line from the export (prefix, text and line end) and
  mark it gone; conflicts MUST be marked with `wgrep-conflict`.
- **R11.** The message MUST be `wgrep: applied A line(s) in F file(s)`, with
  `; skipped C that changed since the export (marked)` appended when C > 0. F counts
  targets that had an edit applied.
- **R12.** If `wgrep-finish-edit` ran in insert state, evil's state MUST be set to normal.
- **R13.** `RET` on a line after edits are applied MUST still lead to its place (R9).

### All or nothing, as far as it can be

- **R18.** Before any target is edited, every target MUST be found (a file no buffer visits
  is visited) and every changed line checked (R7). If finding one fails, nothing is edited
  or saved and the error is `wgrep: nothing applied: MESSAGE`, of the failure's kind.
- **R19.** Every target's transaction MUST be made before any target is saved. If one
  fails, the transactions already made MUST be taken back (each such target's text is
  what it was before, and it is unmodified again if it was), the conflicts marked (R10),
  and the error is `wgrep: nothing applied: MESSAGE`, of the failure's kind.
- **R20.** Targets MUST be saved in R7's order. If a save fails, that target and every
  target after it MUST be taken back as in R19 (none of them is saved); the targets saved
  before it count as applied (R9, R10 and R11's counts for them alone), and the command
  fails, with the failure's kind, with R11's message followed by
  `; could not save NAME: MESSAGE; its edits were not applied`, or `its edits and those of
  N more file(s) were not applied` when targets after it were taken back. Their lines stay
  edited in the export, so a later finish applies them.
- **R21.** An export R1 does not take (fewer lines than `1 + places`) MUST say
  `wgrep: this export has fewer lines than places; it stays read-only`. One that cannot be
  made writable or guarded MUST say `wgrep: this export could not be made editable`, then
  `: MESSAGE` when there is one, then `; it stays read-only`, and stay read-only.

### Targets, precisely

- **R22.** When two or more changed lines go to the same target line (two places of one
  line, as references on one line give), they MUST all be skipped as conflicts (marked,
  counted in R11's C), unless they are all edits with the same text, which is applied once
  and counted once.
- **R23.** A changed line MUST be applied to the line its place stands for now: an edit
  made to a target since the export (by the owner, Lisp, a revert, another export's
  finish) MUST move the place as a mark at the line's start moves, and a place whose line
  was deleted is a conflict. R7's check then compares that line. Precisely: while a buffer
  holds the target (open at the export, or visited after it), each place keeps a range of
  owner `wgrep-place:EXPORT` over its line and line end there; the place's line is the
  line the range starts on, and the place is lost (a conflict from then on) when the range
  was not empty and is now, when it no longer starts a line, or when it is gone. When that
  buffer is killed, the place keeps the line its range stood at. A target no buffer held
  since the export is taken at the place's line (R7's check guards it). After a finish the
  places of each target finished are told their lines (R9, R13).
- **R24.** Targets MUST be ordered: file targets by their paths (byte order), then the
  targets that are buffers without a file, by buffer id. R20's "after it" is this order.
- **R25.** A place whose line is at or past its target's line count MUST be a conflict.
  R7's comparison is of whole lines, character for character, without the line end: no
  white space or case is ignored.
- **R26.** A target already modified before the finish MUST be saved whole (its earlier
  unsaved edits with wgrep's); if taken back (R19, R20) it gets its text from before the
  finish and stays modified.
- **R27.** A buffer visited for a finish MUST stay open after any outcome; after a failure
  (R18 to R20) it is unmodified.
- **R28.** An edited line's text MAY hold line breaks (typed in the export): it replaces
  the one target line with as many lines, and R9 moves the places below by their count.
- **R29.** An editable export with edits not applied is unsaved work
  (`spec/core/files.md#R83`): killing it, closing its workspace and quitting edom MUST ask
  first, as they ask about a file's buffer (`Buffer NAME modified; kill anyway? (yes or no)
  `). A yes MUST forget the edits without writing anything (R16). An export as taken, and
  one whose edits were all applied or thrown away, holds none. (Revised
  2026-11-22 by the owner: Emacs's wgrep forgets them unasked; edom asks, as for any unsaved
  work.)

### What is taken and what is written, third pass

- **R30.** R1 MUST take an export only if it is laid out one line per place: for each place
  `i`, line `1 + i` carries the core's entry mark for entry `i` at its start, its prefix
  holds no line break, and the text has exactly `1 + places` line breaks before the text
  after the last line. Otherwise it MUST say R21's first message and stay read-only. (A path
  with a line feed, which a language server can name, `spec/packages/lsp.md#R61`, would
  otherwise shift every later line's original, guard and place by one.)
- **R31.** Edits pending in an editable export MUST NOT be thrown away by its search run
  again: when the result of a `g r` started with no edits pending arrives and R5's
  `ExportBusy` now answers (the owner edited while it ran), the list MUST stay as it is and
  the core say R5's text. (The check at the start of `g r` alone is not enough: the export
  stays writable while the search runs.)
- **R32.** A target whose buffer visits a file that changed on disk since the buffer read or
  saved it (`spec/core/files.md#R39`'s look) MUST have every changed line of it skipped as a
  conflict at R18's check, before any edit. A save in R20 MUST NOT open a question: a save
  that would ask (`spec/core/files.md#R16`) counts as a save that failed, with message
  `NAME has changed since visited or saved`; it is never counted as applied.
- **R33.** Only the owner's edits MUST be written back: if any changed line's text or
  deletion mark was changed by a transaction or command made for a principal other than the
  owner (a guarded package's, a remote-control request's; `spec/security/principals.md`),
  `wgrep-finish-edit` MUST apply nothing and fail with `bad-input`
  `wgrep: lines of this export were changed by PRINCIPAL; C-c C-k throws the edits away`.
  (A finish is the owner's key, but what it writes is whatever the export holds.)

### Aborting and deleting

- **R14.** `wgrep-abort-changes` MUST give every line not removed its original back (one
  transaction, source `user`), clear every deletion mark, remove the marks, and say
  `wgrep: edits thrown away`. Not an editable export: R6's error.
- **R15.** `wgrep-mark-deletion` MUST toggle the deletion mark of the line at point, draw
  it with `wgrep-delete`, and say `wgrep: the file line is deleted when the edits are
  applied` or `wgrep: not deleted`. At no line: `bad-input` `No line here`. Emptying a
  line's text MUST only empty its file line.

### Lifecycle

- **R16.** Killing an editable export MUST forget it.
- **R17.** Disabling the package MUST make every editable export read-only again and drop
  its marks; disabled, a new export stays the core's read-only list.

## 5. State and persistence

In memory, per editable export: its lines (place, original, deletion mark, gone) and the
cached count. Nothing of its own on disk; it writes the target files through their buffers
(`save_buffer`).

## 6. Errors

| Kind | Message | When |
|---|---|---|
| `bad-input` | `This buffer is not an editable export` | R6, R14, R15 |
| `bad-input` | `No line here` | R15 |
| the core's file errors | `wgrep: nothing applied: MESSAGE` | visiting a target, or a target's edit failing (R18, R19) |
| the core's file errors | R11's message, then `; could not save NAME: MESSAGE; ...` | saving a target (R20) |
| (echo area) | `wgrep: this export has fewer lines than places; it stays read-only` | R21, R30 |
| (echo area) | R5's `N edited line(s) not applied: ...` | a search run again finishing over edits (R31) |
| the core's file errors | R11's message, then `; could not save NAME: NAME has changed since visited or saved; ...` | R32 |
| `bad-input` | `wgrep: lines of this export were changed by PRINCIPAL; C-c C-k throws the edits away` | R33 |

## 7. Security

Runs as `wgrep`. It writes only the files of the export's places, through the buffers that
visit them (opened through the core, under its file checks), and only on
`wgrep-finish-edit`, an `external` command, which macros and agents may not run unasked.
It runs no programs.

The places come from the core's export of a prompt the owner ran; the text of each line is
the file's, as data. A file's content (a repository's) cannot make wgrep write: only lines
the owner changed or marked are written (R4, R7), each only to the line it was exported
from (R22, R23, R25), and a line that changed since is skipped. The paths are the core's
places, not resolved again; the core's file checks apply when they are visited and saved.

Attackers that reach it, and what each cannot do:

- **A repository's files and names** (searched, untrusted or not): their text is data;
  a name that breaks the export's lines cannot shift edits onto other places (R30).
- **A language server** (an exported references list): its paths are cleaned by the
  client (`spec/packages/lsp.md#R61`) and checked here (R30). It can name files outside
  its project, which the owner's edits of those lines then change; a server already runs
  as the owner once trusted, so this gives it nothing it lacks.
- **A guarded package or a remote-control client** that edits the export's text: its
  edits are never written back by the owner's `C-c C-c` (R33); it cannot run
  `wgrep-finish-edit` itself (`external`; `spec/security/principals.md`).
- **Another program writing a target file meanwhile**: its change is not overwritten
  unasked (R32), and a question about it is never taken for a save (R32).

## 8. Performance

Counting is cached per buffer revision (and dropped when a deletion mark changes) so that
the mode line does not recount each frame.

- **P1.** Finishing an export of L lines with E changed lines MUST take time in
  O(L + E log E + the targets' text), not E × L: R9's moving of places MUST NOT scan every
  line once per applied edit. Bench: none (a target of 100 000 lines with 10 000 edits
  under 1 s on the reference machine is the aim).

## 9. Conformance

| Rule | Test (in `tests/wgrep.rs`) |
|---|---|
| R1 | `edits_in_two_files_are_written_back_one_undo_step_per_file` (editable), `prefixes_cannot_be_edited_and_emptying_or_deleting_a_line_does_what_it_says` |
| R2 | `prefixes_cannot_be_edited_and_emptying_or_deleting_a_line_does_what_it_says` |
| R3 | `prefixes_cannot_be_edited_and_emptying_or_deleting_a_line_does_what_it_says` |
| R4 | `edits_in_two_files_are_written_back_one_undo_step_per_file`, `abort_restores_the_exported_text` |
| R5 | `edits_in_two_files_are_written_back_one_undo_step_per_file` (`g r` fails), `edits_pending_refuse_g_r_with_a_reason` |
| R6 | `abort_restores_the_exported_text` (`no changes`), `finishing_in_insert_state_goes_to_normal_and_the_commands_say_what_they_did` (the error) |
| R7 | `edits_in_two_files_are_written_back_one_undo_step_per_file` (one undo step per file), `a_line_changed_since_the_export_is_skipped_marked_and_reported`, `prefixes_cannot_be_edited_and_emptying_or_deleting_a_line_does_what_it_says` (deletion), `deleting_the_first_line_of_a_file_takes_its_line_end` |
| R8 | `edits_in_two_files_are_written_back_one_undo_step_per_file` |
| R9 | `prefixes_cannot_be_edited_and_emptying_or_deleting_a_line_does_what_it_says`, `many_edits_that_add_lines_finish_in_time_and_move_every_place` |
| R10 | `prefixes_cannot_be_edited_and_emptying_or_deleting_a_line_does_what_it_says` (removed), `a_line_changed_since_the_export_is_skipped_marked_and_reported` (marked) |
| R11 | `edits_in_two_files_are_written_back_one_undo_step_per_file`, `a_line_changed_since_the_export_is_skipped_marked_and_reported` |
| R12 | `finishing_in_insert_state_goes_to_normal_and_the_commands_say_what_they_did` |
| R13 | `prefixes_cannot_be_edited_and_emptying_or_deleting_a_line_does_what_it_says`, `a_place_moves_with_the_edits_made_to_its_target_since_the_export` |
| R14 | `abort_restores_the_exported_text` |
| R15 | `abort_restores_the_exported_text`, `prefixes_cannot_be_edited_and_emptying_or_deleting_a_line_does_what_it_says`, `finishing_in_insert_state_goes_to_normal_and_the_commands_say_what_they_did` (the messages, `No line here`) |
| R16 | `killing_an_export_with_edits_writes_nothing_and_forgets_it` |
| R17 | `disabled_the_export_is_a_read_only_list` (new export); taking back an existing one unchecked |
| R18 | `an_edit_that_fails_applies_nothing_and_takes_back_what_was_made` (the message's form), `a_save_that_fails_keeps_what_was_saved_and_takes_back_the_rest`; a failing visit unchecked |
| R19 | `an_edit_that_fails_applies_nothing_and_takes_back_what_was_made` |
| R20 | `a_save_that_fails_keeps_what_was_saved_and_takes_back_the_rest` |
| R21 | unchecked (the core makes no such export) |
| R22 | `two_changes_of_one_target_line_are_both_skipped_unless_they_are_the_same` |
| R23 | `a_place_moves_with_the_edits_made_to_its_target_since_the_export`, `a_place_whose_line_was_deleted_since_the_export_is_a_conflict` |
| R24 | `a_save_that_fails_keeps_what_was_saved_and_takes_back_the_rest` (files by path); buffer targets unchecked |
| R25 | unchecked |
| R26 | unchecked |
| R27 | unchecked |
| R28 | `many_edits_that_add_lines_finish_in_time_and_move_every_place` |
| R29 | `killing_an_export_with_edits_writes_nothing_and_forgets_it`, `applied_or_thrown_away_edits_leave_nothing_to_ask_about` |
| R30 | untested |
| R31 | `edits_made_while_the_search_runs_again_are_kept` |
| R32 | `a_file_changed_on_disk_is_skipped_and_nothing_asks` (the save's own refusal, `Ed::save_buffer_unasked`, is reached only by a change between the check and the save: unchecked) |
| R33 | untested |
| P1 | `many_edits_that_add_lines_finish_in_time_and_move_every_place` (1000 edits, advisory timing) |

Unchecked: R17 for an export taken before disabling, R18's failing visit, R21, R25 to
R27, R30, R33 (wholly unchecked: R21, R25 to R27, R30, R33; R24's buffer targets).

### Tests to tag

None: every test cited above carries its `// spec:` comment.

## 10. Divergences

Found in the third pass (2026-11-21), against `fe4d0822`, by reading the code; the rules
stand, the code is to follow:

- **D1 (R30).** `wgrep_take` checks only `len_lines() >= 1 + places`
  (`src/lib.rs:222`) and then takes line `1 + i` as place `i`'s (`:233`) and
  its first `place.prefix` characters as the prefix, without looking at the entry mark
  (`EXPORT_ENTRY_PROP`, `core/src/pickers/embark.rs:446` to `:458`) or for a line break in
  the prefix. The core writes a place's path into its prefix as it is
  (`core/src/pickers/embark.rs:388` to `:390`), and the places of a language server's answer
  may hold a line feed (`spec/packages/lsp.md` D6): every later line's original and guard is
  then one line off, and the read-only runs map the owner's edit of one line to the next
  place's file.
- **D2 and D3: resolved on 2026-11-22 (branch `data-and-packages`).** D2 (R31,
  `edits_made_while_the_search_runs_again_are_kept`): `export_relist` asks `ExportBusy`
  again when the search ends and keeps the list. D3 (R32,
  `a_file_changed_on_disk_is_skipped_and_nothing_asks`): a target whose file changed on
  disk is skipped whole as conflicts, and the saves go through `Ed::save_buffer_unasked`
  (`spec/core/files.md#R82`), which fails where `save_buffer` would ask. The texts as
  found:
- **D2 (R31).** The core checks `ExportBusy` only when `g r` starts
  (`core/src/pickers/embark.rs:538`); `export_relist` (`:598` to `:622`) replaces the whole
  text when the search ends, and the export is writable while it runs, so lines edited
  meanwhile are thrown away and `wgrep_take` forgets them. (The fix is the core's; the rule
  is stated here, where `ExportBusy`'s contract is.)
- **D3 (R32).** `wgrep_finish` checks only the target buffer's text (`lib.rs:666` to
  `:681`), not whether its file changed on disk; and `save_buffer` (`:768`) returns `Ok`
  after opening the core's `NAME has changed since visited or saved. Save anyway?` question
  (`core/src/files.rs:963` to `:976`), so the target is counted applied, its lines'
  originals replaced (`:846` to `:865`), though nothing was written; a `no` then leaves it
  edited and unsaved while the other targets were saved.
- **D4 (R33).** Resolved (security round 3, SEC-0136): an export made editable takes only the owner's edits (`set_buffer_owner_edits_only`), so no other principal's text is written back. Tested (the core's rule): `core/tests/principals.rs::a_buffer_of_the_owners_edits_takes_none_of_another_principals`. As first found: wgrep compares texts only (`wgrep_changed`, `lib.rs:583` to `:616`;
  `wgrep_finish`, `:618` to `:643`); it does not know or ask who made an edit, so text a
  guarded package or a remote-control client put in the export is written to the files by
  the owner's next `C-c C-c`. Whether such a principal can edit the export at all is
  `spec/security/principals.md`'s (R44: "the commands that only edit"); the rule holds
  either way.

Found on 2026-11-21 against `main` (`3d65a33a`), and resolved on branch
`package-fixes-wgrep-majutsu` (PICK-0016):

- **R22** (fixed): changed lines of one target line were applied one after another, the
  later replacing the earlier, and a deletion before an edit made the edit replace the line
  below. They are now grouped by the target line and all skipped unless they are the same
  edit; `two_changes_of_one_target_line_are_both_skipped_unless_they_are_the_same`.
- **R23** (fixed): places were line numbers moved only by wgrep's own edits, so a line
  inserted above a place made an edit land on the line above. Places now follow their
  target's edits by a range (R23's second half);
  `a_place_moves_with_the_edits_made_to_its_target_since_the_export`,
  `a_place_whose_line_was_deleted_since_the_export_is_a_conflict`.
- **R7** (fixed, found while fixing R22): a deleted first line kept its line end (the code
  took the line end before the line when it could not see one after it, and `line_end`
  stops before the newline), leaving an empty line;
  `deleting_the_first_line_of_a_file_takes_its_line_end`.
- **R1/R21** (not reproduced; message added): making the buffer writable and drawing the
  guards fail only when the buffer is gone, which the code has checked just before, so the
  silent return could not be reached. The message R21 now gives covers it if it ever is.
- **P1** (fixed): the places are moved once per target, by a binary search over the sums of
  the edits above them, and the conflicts are a set:
  `many_edits_that_add_lines_finish_in_time_and_move_every_place`.

Found in the third pass of 2026-11-22 (the spec unsure):

- **D5 (R29, against `spec/core/files.md#R83`).** Resolved (fourth round): the owner chose files R83 (2026-11-22): R29 now says an export with edits not applied is unsaved work; `wgrep_take` declares the export unsaved work (`set_buffer_unsaved_work`) and marks it saved as taken, and a finish that applied every edit, or an abort, marks it saved again. As found: R29 forgets an export's edits on kill
  without asking, as Emacs's wgrep does, while the core's R83 names "an export being
  edited" among the unsaved work a package must be able to declare; wgrep declares none
  (no `set_buffer_unsaved_work` in `src/lib.rs`), so quitting edom with
  edits not applied loses them unasked. Which holds is the owner's to say; until then R29
  stands and the code matches it. D1 (R30) is still open: `wgrep_take` checks only the
  line count (`src/lib.rs:222`), and the core still writes a place's path
  into its prefix raw (`core/src/pickers/embark.rs:389`).

### Ninth pass (2026-11-24)

- **D6 (R33; test does not cross the boundary).** R33 (another principal's edits of an
  export are never written back) has no test here; the core's owner-only buffers it rests
  on are tested only with the principal set inside the core
  (`core/tests/principals.rs::a_buffer_of_the_owners_edits_takes_none_of_another_principals`),
  and `Editor::refuse_others_edit` passes every edit made while no principal acts
  (`core/src/editor.rs:1012-1024`). No test edits an export through the Lisp host's
  `ops` or the remote-control socket. Found by reading.
