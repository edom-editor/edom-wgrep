//! The wgrep package (PICK-0014): an exported search or list of lines
//! (`embark-export`, `C-c C-e` in a prompt) can be edited like any buffer, and the edits
//! written back to the files, as wgrep does for a grep buffer.
//!
//! When the core exports a list of places ([`event::AfterExport`]), the package makes the
//! buffer writable and the `file:line:` prefixes (and the line ends between them)
//! read-only with the core's `read-only` text property, so that only the text of each line
//! can change. Each line remembers the text it had.
//!
//! - `C-c C-c` (`Z Z` in normal state), `wgrep-finish-edit`: every changed line replaces
//!   its line in the file's buffer (the file is opened if no buffer visits it), one
//!   transaction per file, and the buffers are saved. A line whose file line no longer has
//!   the text it had at the export is skipped, marked and reported; the rest are applied.
//!   As far as it can, it applies all or nothing: every file is opened and checked before
//!   any edit, every edit is made before any save, and if an edit or a save fails the
//!   buffers not yet saved are given their text back; the error says what was applied.
//! - `C-c C-k` (`Z Q`), `wgrep-abort-changes`: the lines get their exported text back.
//! - `C-c C-d`, `wgrep-mark-deletion`: marks the line at point so that its file line is
//!   deleted when the edits are applied, or unmarks it (emptying the text only empties it).
//!
//! The mode line says how many lines have edits not yet applied, and the core does not run
//! the search again (`g r`) while there are any ([`service::ExportBusy`]). Disabled, the
//! export is a read-only list, as the core makes it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use edom_api::evil::EvilState;
use edom_api::here;
use edom_api::package::{event, service, Manifest, NativePackage};
use edom_api::Command;
use edom_api::{
    Buffer, BufferId, Ed, Effect, ExportedPlace, ModeLineJob, TextSnapshot, TxnSource, Value,
    WireError, BAD_INPUT, NODE_PRECEDENCE, READ_ONLY_PROP,
};

/// The package's name: its principal, and the prefix of its settings (decision 0182).
pub const PACKAGE: &str = "edom-wgrep";

/// The package's context layer: in an editable export, in every input state.
pub const WGREP_LAYER: &str = "wgrep";
/// Its layer in evil's normal state: `Z Z`, `Z Q`.
pub const WGREP_NORMAL_LAYER: &str = "wgrep/normal";
/// The owner of the marks of lines to delete and of lines skipped.
pub const WGREP_OWNER: &str = "wgrep";
/// The face of a line whose file line is deleted when the edits are applied.
pub const WGREP_DELETE_FACE: &str = "wgrep-delete";
/// The face of a line skipped because its file line changed since the export.
pub const WGREP_CONFLICT_FACE: &str = "wgrep-conflict";
/// The read-only text's value after the last line: it belongs to no line.
const END: i64 = -1;
/// What is said of an export whose lines do not match its places, left read-only.
pub const NOT_TAKEN: &str = "wgrep: this export has fewer lines than places; it stays read-only";
/// The start of what is said of an export that could not be made writable or guarded.
const NOT_EDITABLE: &str = "wgrep: this export could not be made editable";

/// What a place becomes when its target is opened: the export's line, the target's line
/// now when it has that line, and the span to anchor there.
type Placed = (usize, Option<usize>, Option<(usize, usize)>);

/// Where a place's line is in an open target: a range over the line and its line end, which
/// moves with the target's edits as a mark at the line's start does (R23).
#[derive(Debug, Clone, Copy)]
struct Anchor {
    buffer: BufferId,
    range: u64,
    /// The range had text when it was made: empty now, its line was deleted.
    nonempty: bool,
}

/// One line of an editable export.
#[derive(Debug, Clone)]
struct Line {
    place: ExportedPlace,
    /// The text of its file line when it was exported, or when edits were last applied.
    original: String,
    /// Its file line is deleted when the edits are applied.
    delete: bool,
    /// Applied as a deletion: the line is gone from the export.
    gone: bool,
    /// Where its line is in its target while a buffer holds the target.
    anchor: Option<Anchor>,
    /// Its line was deleted, or its target's text replaced, since the export: an edit of it
    /// is a conflict from now on.
    lost: bool,
}

impl Line {
    fn dest(&self) -> Dest {
        match &self.place.file {
            Some(path) => Dest::File(path.clone()),
            None => Dest::Buffer(self.place.buffer),
        }
    }
}

/// An export the package made editable.
#[derive(Debug, Default)]
struct Editable {
    lines: Vec<Line>,
    /// The buffers holding anchors of its lines.
    anchored: HashSet<BufferId>,
    /// The buffer revision `changed` was counted at, and the count.
    counted: Mutex<Option<(u64, usize)>>,
}

#[derive(Default)]
struct WgrepState {
    exports: HashMap<BufferId, Editable>,
}

/// Where the edits of one file or buffer go.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Dest {
    File(PathBuf),
    Buffer(BufferId),
}

/// Where each of an export's lines of a target stands in it now, by the export's line
/// (`None`: lost).
type LinesNow = HashMap<usize, Option<usize>>;

/// One edit of a target line.
struct Change {
    /// The target line now (R23), counted from 0.
    at: usize,
    /// The export's line it comes from.
    line: usize,
    /// Its new text (`None`: delete the file line).
    new: Option<String>,
    /// Other export lines of the same target line with the same text, applied with it once
    /// (R22).
    also: Vec<usize>,
}

/// A target's edits, checked and about to be applied, and what it was before them.
struct Target {
    dest: Dest,
    id: BufferId,
    /// Its changes, bottom up.
    changes: Vec<Change>,
    /// Where each of the export's lines of this target stands now (`None`: lost).
    now: LinesNow,
    /// Its text and whether it was modified, before the edits.
    before: TextSnapshot,
}

/// The owner of the anchors the export `export` keeps in its targets: one per export, so
/// that it clears only its own.
fn anchor_owner(export: BufferId) -> String {
    format!("wgrep-place:{export}")
}

/// `error`, from before any edit was applied (or after those applied were taken back).
fn nothing_applied(error: WireError) -> WireError {
    WireError::new(
        error.kind,
        format!("wgrep: nothing applied: {}", error.message),
    )
}

fn not_editable() -> WireError {
    WireError::new(BAD_INPUT, "This buffer is not an editable export")
}

/// The span of line `at` of `leaf` with its line end, if it has one.
fn line_span(leaf: &Buffer, at: usize) -> (usize, usize) {
    let start = leaf.line_start(at);
    let end = if at + 1 < leaf.len_lines() {
        leaf.line_start(at + 1)
    } else {
        leaf.len_chars()
    };
    (start, end)
}

fn is_editable(ed: &Ed, buffer: BufferId) -> bool {
    wgrep_ref(ed).is_some_and(|s| s.exports.contains_key(&buffer))
}

/// The package (decision 0039): registered by every session through `edom-packages`.
pub fn package() -> NativePackage {
    NativePackage {
        manifest: || {
            let mut m = Manifest::new(
                PACKAGE,
                env!("CARGO_PKG_VERSION"),
                "Edit an exported search or list of lines and write the edits back (wgrep)",
            );
            m = m.power(edom_api::package::Power::service("buffer-job"));
            m = m.power(edom_api::package::Power::service("export-busy"));
            m = m.power(edom_api::package::Power::service("focus-layer"));
            // Named edom-wgrep since decision 0182; the old name works for one version.
            m.formerly = Some("wgrep");
            m.provides = vec![edom_api::package::Feature::new("wgrep")];
            m
        },
        enable,
        disable: Some(disable),
        on_set: None,
    }
}

/// Exports the package made editable become read-only lists again.
fn disable(ed: &mut Ed) {
    let buffers: Vec<BufferId> = wgrep_ref(ed)
        .map(|s| s.exports.keys().copied().collect())
        .unwrap_or_default();
    for buffer in buffers {
        ed.clear_ranges(buffer, WGREP_OWNER);
        let _ = ed.set_buffer_read_only(buffer, true);
        wgrep_forget(ed, buffer);
    }
}

fn enable(ed: &mut Ed) -> Result<(), WireError> {
    use Effect::{External, Local, Reversible};
    // wgrep's faces (decision 0149): a deleted line as a removed one is drawn, a skipped
    // one behind a hue of error.
    ed.define_face(
        edom_api::FaceSpec::new(
            WGREP_DELETE_FACE,
            "A line whose file line is deleted when the edits are applied.",
        )
        .inherit("diff-removed"),
    )?;
    ed.define_face(
        edom_api::FaceSpec::new(
            WGREP_CONFLICT_FACE,
            "A line skipped because its file line changed since the export.",
        )
        .background(edom_api::FaceColor::Tint {
            light: 0x00FF_B8B8,
            dark: 0x007A_1F1F,
        }),
    )?;
    for layer in [WGREP_LAYER, WGREP_NORMAL_LAYER] {
        ed.define_layer(layer, NODE_PRECEDENCE);
    }
    // wgrep's name of the keymap (decision 0125).
    ed.alias_layer("wgrep-mode-map", WGREP_LAYER);
    ed.define_command(
        Command::new(
            "wgrep-finish-edit",
            External,
            "Write the edits of an exported search or list of lines back: each changed line \
             replaces its line in its file (opened if no buffer visits it), one undo step per \
             file, and the files are saved. A line whose file line changed since the export is \
             skipped, marked and reported.",
            here!(),
        )
        .keys(&[(WGREP_LAYER, "C-c C-c"), (WGREP_NORMAL_LAYER, "Z Z")])
        .run(|ed, inv| {
            wgrep_finish(ed, inv.buffer)?;
            if ed.evil_state() == Some(EvilState::Insert) {
                ed.evil_set_state_of(inv.buffer, EvilState::Normal);
            }
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "wgrep-abort-changes",
            Reversible,
            "Throw away the edits of an exported search or list of lines: every line gets the \
             text it was exported with back, and no line is to be deleted.",
            here!(),
        )
        .keys(&[(WGREP_LAYER, "C-c C-k"), (WGREP_NORMAL_LAYER, "Z Q")])
        .run(|ed, inv| wgrep_abort(ed, inv.buffer)),
    );
    ed.define_command(
        Command::new(
            "wgrep-mark-deletion",
            Local,
            "In an exported search or list of lines, have the file line of the line at point \
             deleted when the edits are applied, or not any more. Emptying a line's text only \
             empties its file line.",
            here!(),
        )
        .keys(&[(WGREP_LAYER, "C-c C-d")])
        .run(|ed, inv| wgrep_mark_deletion(ed, inv.buffer)),
    );
    ed.add_hook::<event::AfterExport>(wgrep_take)?;
    ed.provide::<service::ExportBusy>(|ed, buffer| {
        let n = wgrep_changed(ed, buffer);
        (n > 0).then(|| {
            format!(
                "{n} edited line{} not applied: C-c C-c applies, C-c C-k throws them away",
                if n == 1 { "" } else { "s" }
            )
        })
    })?;
    ed.provide::<service::FocusLayer>(|ed, base, buffer| {
        (base == WGREP_LAYER).then(|| is_editable(ed, buffer))
    })?;
    ed.provide::<service::BufferJob>(|ed, buffer| {
        if !is_editable(ed, buffer) {
            return None;
        }
        let n = wgrep_changed(ed, buffer);
        (n > 0).then(|| ModeLineJob {
            text: format!("wgrep: {n} edited"),
            fraction: None,
        })
    })?;
    ed.add_hook::<event::KillBuffer>(|ed, buffer| {
        wgrep_forget(ed, buffer);
        // A target killed: its lines keep the line their anchor stands at.
        wgrep_target_killed(ed, buffer);
    })?;
    // A target opened: its lines follow its edits from now on (R23).
    ed.add_hook::<event::VisitFile>(wgrep_target_visited)?;
    Ok(())
}

fn wgrep_mut<'e>(ed: &'e mut Ed<'_>) -> &'e mut WgrepState {
    ed.package_state_or_default::<WgrepState>()
}

fn wgrep_ref<'e>(ed: &'e Ed<'_>) -> Option<&'e WgrepState> {
    ed.package_state::<WgrepState>()
}

/// Make the export `buffer` editable: remember each line's text, guard the prefixes.
fn wgrep_take(ed: &mut Ed, buffer: BufferId) {
    // Listed again (`g r`): what was kept of the old list goes.
    wgrep_forget(ed, buffer);
    let Some(places) = ed.exported_places(buffer) else {
        return;
    };
    let Ok(leaf) = ed.buf(buffer) else {
        return;
    };
    let header = 1;
    if leaf.len_lines() < header + places.len() {
        // Not an export of one line per place: it stays the core's read-only list.
        ed.set_message(NOT_TAKEN);
        return;
    }
    // Read-only: the header and the first prefix; then each line end and the next
    // prefix; the last line end. Each run's value is the line it leads into, so runs
    // that touch (an empty line) stay apart.
    let mut runs = Vec::with_capacity(places.len() + 1);
    let mut lines = Vec::with_capacity(places.len());
    let mut from = 0;
    for (i, place) in places.iter().enumerate() {
        let line = header + i;
        let start = leaf.line_start(line);
        let prefix_end = start + place.prefix;
        runs.push((from, prefix_end, i as i64));
        let end = leaf.line_end(line);
        let text_end = if leaf.char_at(end.saturating_sub(1)) == Some('\n') {
            end - 1
        } else {
            end
        };
        let original = leaf.substring(prefix_end, text_end).unwrap_or_default();
        lines.push(Line {
            place: place.clone(),
            original,
            delete: false,
            gone: false,
            anchor: None,
            lost: false,
        });
        from = text_end;
    }
    let len = leaf.len_chars();
    if from < len {
        runs.push((from, len, END));
    }
    // What it holds is written to the files: only the owner's edits (wgrep.md D4).
    if let Err(error) = ed
        .set_buffer_owner_edits_only(buffer, true)
        .and_then(|()| ed.set_buffer_read_only(buffer, false))
    {
        ed.set_message(format!(
            "{NOT_EDITABLE}: {}; it stays read-only",
            error.message
        ));
        return;
    }
    // Not a transaction: undo in the export must not take the guards away.
    let drawn = ed.draw_buffer(buffer, |leaf| {
        for (start, end, value) in &runs {
            leaf.set_prop_raw(*start, *end, READ_ONLY_PROP, &Value::Int(*value));
        }
    });
    if drawn.is_none() {
        let _ = ed.set_buffer_read_only(buffer, true);
        ed.set_message(format!("{NOT_EDITABLE}; it stays read-only"));
        return;
    }
    ed.clear_ranges(buffer, WGREP_OWNER);
    // The targets open now follow their edits from here (R23).
    let mut by_dest: BTreeMap<Dest, Vec<usize>> = BTreeMap::new();
    for (i, line) in lines.iter().enumerate() {
        by_dest.entry(line.dest()).or_default().push(i);
    }
    wgrep_mut(ed).exports.insert(
        buffer,
        Editable {
            lines,
            anchored: HashSet::new(),
            counted: Mutex::new(None),
        },
    );
    // Edits not applied are unsaved work: killing the export and quitting ask first, as
    // they ask about a file's buffer (R29, spec/core/files.md#R83; the owner's call,
    // 2026-11-22). As taken, it holds none.
    let _ = ed.set_buffer_unsaved_work(buffer, true);
    ed.mark_saved(buffer);
    for (dest, of) in by_dest {
        let target = match &dest {
            Dest::File(path) => ed.find_file_buffer(path),
            Dest::Buffer(id) => ed.buf(*id).is_ok().then_some(*id),
        };
        if let Some(target) = target {
            wgrep_anchor_target(ed, buffer, target, &of, None);
        }
    }
}

/// Forget the export `buffer`: its anchors in its targets go.
fn wgrep_forget(ed: &mut Ed, buffer: BufferId) {
    let Some(old) = ed
        .package_state_mut::<WgrepState>()
        .and_then(|s| s.exports.remove(&buffer))
    else {
        return;
    };
    let owner = anchor_owner(buffer);
    for target in old.anchored {
        ed.clear_ranges(target, &owner);
    }
}

/// Anchor the lines `lines` of the export `buffer` in `target`, at the target lines
/// `now` gives (their place's line without it), after the anchors they had there go.
/// A line `now` says is lost is marked lost and has none. Each place's line is set to
/// where it stands, and the core told when it moved.
fn wgrep_anchor_target(
    ed: &mut Ed,
    buffer: BufferId,
    target: BufferId,
    lines: &[usize],
    now: Option<&LinesNow>,
) {
    let owner = anchor_owner(buffer);
    ed.clear_ranges(target, &owner);
    let Some(editable) = wgrep_ref(ed).and_then(|s| s.exports.get(&buffer)) else {
        return;
    };
    let Ok(leaf) = ed.buf(target) else {
        return;
    };
    // What each line becomes: its line now (with the span to anchor, when the target
    // has that line), or lost.
    let mut plan: Vec<Placed> = Vec::new();
    for &i in lines {
        let Some(line) = editable.lines.get(i) else {
            continue;
        };
        if line.gone {
            continue;
        }
        let at = if line.lost {
            None
        } else {
            match now {
                Some(now) => now.get(&i).copied().unwrap_or(Some(line.place.line)),
                None => Some(line.place.line),
            }
        };
        let span = at.and_then(|at| (at < leaf.len_lines()).then(|| line_span(leaf, at)));
        plan.push((i, at, span));
    }
    let mut anchors: Vec<(usize, Option<usize>, Option<Anchor>)> = Vec::new();
    for (i, at, span) in plan {
        let anchor = span.and_then(|(start, end)| {
            ed.add_range(target, start, end, &owner, None, Value::nil())
                .ok()
                .map(|range| Anchor {
                    buffer: target,
                    range,
                    nonempty: end > start,
                })
        });
        anchors.push((i, at, anchor));
    }
    let mut moved = Vec::new();
    if let Some(editable) = wgrep_mut(ed).exports.get_mut(&buffer) {
        editable.anchored.insert(target);
        for (i, at, anchor) in anchors {
            let line = &mut editable.lines[i];
            line.anchor = anchor;
            match at {
                None => line.lost = true,
                Some(at) if line.place.line != at => {
                    line.place.line = at;
                    moved.push((line.place.entry, at));
                }
                Some(_) => {}
            }
        }
    }
    for (entry, at) in moved {
        ed.set_exported_place_line(buffer, entry, at);
    }
}

/// Where the lines `of` stand now in `target` (R23): by their anchor there; by their
/// place's line when the target has no anchor of theirs (it was not open); `None` when
/// their line was deleted or the target's text replaced since.
fn wgrep_lines_now(ed: &Ed, lines: &[Line], of: &[usize], target: BufferId) -> LinesNow {
    let mut now = HashMap::new();
    let Ok(leaf) = ed.buf(target) else {
        return now;
    };
    let spans: HashMap<u64, (usize, usize)> = ed
        .ranges(target)
        .iter()
        .map(|range| (range.id, (range.start, range.end)))
        .collect();
    for &i in of {
        let line = &lines[i];
        if line.gone {
            continue;
        }
        let at = if line.lost {
            None
        } else {
            match &line.anchor {
                Some(anchor) if anchor.buffer == target => {
                    spans.get(&anchor.range).and_then(|&(start, end)| {
                        if anchor.nonempty && start == end {
                            return None;
                        }
                        let at = leaf.line_of(start);
                        (leaf.line_start(at) == start).then_some(at)
                    })
                }
                _ => Some(line.place.line),
            }
        };
        now.insert(i, at);
    }
    now
}

/// `target` visits a file from now on: the lines of exports that go to it and have no
/// anchor are anchored at their place's line.
fn wgrep_target_visited(ed: &mut Ed, target: BufferId) {
    let Some(path) = ed.buffer_file(target).map(Path::to_path_buf) else {
        return;
    };
    let name = path.file_name().map(|n| n.to_owned());
    let wanted: Vec<(BufferId, Vec<usize>)> = wgrep_ref(ed)
        .map(|s| {
            s.exports
                .iter()
                .filter_map(|(export, editable)| {
                    let mut files: BTreeMap<&Path, Vec<usize>> = BTreeMap::new();
                    for (i, line) in editable.lines.iter().enumerate() {
                        if line.gone || line.lost || line.anchor.is_some() {
                            continue;
                        }
                        if let Some(file) = &line.place.file {
                            // Cheap first: the same file name.
                            if file.file_name().map(|n| n.to_owned()) == name {
                                files.entry(file.as_path()).or_default().push(i);
                            }
                        }
                    }
                    let of: Vec<usize> = files
                        .into_iter()
                        .filter(|(file, _)| ed.find_file_buffer(file) == Some(target))
                        .flat_map(|(_, of)| of)
                        .collect();
                    (!of.is_empty()).then_some((*export, of))
                })
                .collect()
        })
        .unwrap_or_default();
    for (export, of) in wanted {
        // The anchors of other lines of this export in `target` stay: only these lines
        // are anchored, beside them.
        let owner = anchor_owner(export);
        let Ok(leaf) = ed.buf(target) else {
            return;
        };
        let plan: Vec<(usize, usize, usize, usize)> = wgrep_ref(ed)
            .and_then(|s| s.exports.get(&export))
            .map(|e| {
                of.iter()
                    .filter_map(|&i| {
                        let at = e.lines[i].place.line;
                        (at < leaf.len_lines()).then(|| {
                            let (start, end) = line_span(leaf, at);
                            (i, at, start, end)
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut anchors = Vec::new();
        for (i, _, start, end) in plan {
            if let Ok(range) = ed.add_range(target, start, end, &owner, None, Value::nil()) {
                anchors.push((
                    i,
                    Anchor {
                        buffer: target,
                        range,
                        nonempty: end > start,
                    },
                ));
            }
        }
        if let Some(editable) = wgrep_mut(ed).exports.get_mut(&export) {
            editable.anchored.insert(target);
            for (i, anchor) in anchors {
                editable.lines[i].anchor = Some(anchor);
            }
        }
    }
}

/// `target` is about to be killed: the lines anchored in it keep the line their anchor
/// stands at (or are lost), and have no anchor.
fn wgrep_target_killed(ed: &mut Ed, target: BufferId) {
    let exports: Vec<BufferId> = wgrep_ref(ed)
        .map(|s| {
            s.exports
                .iter()
                .filter(|(_, e)| e.anchored.contains(&target))
                .map(|(id, _)| *id)
                .collect()
        })
        .unwrap_or_default();
    for export in exports {
        let Some((lines, of)) = wgrep_ref(ed).and_then(|s| s.exports.get(&export)).map(|e| {
            let of: Vec<usize> = e
                .lines
                .iter()
                .enumerate()
                .filter(|(_, l)| l.anchor.is_some_and(|a| a.buffer == target))
                .map(|(i, _)| i)
                .collect();
            (e.lines.clone(), of)
        }) else {
            continue;
        };
        let now = wgrep_lines_now(ed, &lines, &of, target);
        let mut moved = Vec::new();
        if let Some(editable) = wgrep_mut(ed).exports.get_mut(&export) {
            editable.anchored.remove(&target);
            for i in of {
                let line = &mut editable.lines[i];
                line.anchor = None;
                match now.get(&i).copied().flatten() {
                    None => line.lost = true,
                    Some(at) if at != line.place.line => {
                        line.place.line = at;
                        moved.push((line.place.entry, at));
                    }
                    Some(_) => {}
                }
            }
        }
        for (entry, at) in moved {
            ed.set_exported_place_line(export, entry, at);
        }
    }
}

/// Each line's place in the export now: its text's start and end, and the text.
fn wgrep_texts(ed: &Ed, buffer: BufferId) -> BTreeMap<usize, (usize, usize, String)> {
    let mut texts = BTreeMap::new();
    let Ok(leaf) = ed.buf(buffer) else {
        return texts;
    };
    let runs = leaf.prop_spans(READ_ONLY_PROP);
    for (i, run) in runs.iter().enumerate() {
        let Value::Int(line) = run.value else {
            continue;
        };
        if line < 0 {
            continue;
        }
        let end = runs.get(i + 1).map_or(leaf.len_chars(), |next| next.start);
        let text = leaf.substring(run.end, end).unwrap_or_default();
        texts.insert(line as usize, (run.end, end, text));
    }
    texts
}

/// How many lines have edits not yet applied.
fn wgrep_changed(ed: &Ed, buffer: BufferId) -> usize {
    let Some(editable) = wgrep_ref(ed).and_then(|s| s.exports.get(&buffer)) else {
        return 0;
    };
    let Ok(leaf) = ed.buf(buffer) else {
        return 0;
    };
    let rev = leaf.rev();
    let mut counted = editable
        .counted
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((at, n)) = *counted {
        if at == rev {
            return n;
        }
    }
    let texts = wgrep_texts(ed, buffer);
    let n = editable
        .lines
        .iter()
        .enumerate()
        .filter(|(i, line)| {
            !line.gone
                && (line.delete
                    || texts
                        .get(i)
                        .is_some_and(|(_, _, text)| *text != line.original))
        })
        .count();
    *counted = Some((rev, n));
    n
}

fn wgrep_finish(ed: &mut Ed, buffer: BufferId) -> Result<(), WireError> {
    let lines = wgrep_ref(ed)
        .and_then(|s| s.exports.get(&buffer))
        .map(|e| e.lines.clone())
        .ok_or_else(not_editable)?;
    let texts = wgrep_texts(ed, buffer);
    // The edits, by file or buffer, and every line of each of those (R23 moves them all).
    let mut edits: BTreeMap<Dest, Vec<(usize, Option<String>)>> = BTreeMap::new();
    let mut of_dest: BTreeMap<Dest, Vec<usize>> = BTreeMap::new();
    for (i, line) in lines.iter().enumerate() {
        if line.gone {
            continue;
        }
        let dest = line.dest();
        of_dest.entry(dest.clone()).or_default().push(i);
        let now = texts.get(&i).map(|(_, _, text)| text.clone());
        let new = if line.delete {
            None
        } else {
            match now {
                Some(text) if text != line.original => Some(text),
                _ => continue,
            }
        };
        edits.entry(dest).or_default().push((i, new));
    }
    if edits.is_empty() {
        ed.set_message("wgrep: no changes");
        return Ok(());
    }
    // First every target is found (a file no buffer visits is visited) and every line
    // checked: one that changed since the export is skipped. A failure here changes
    // nothing.
    let mut conflicts: HashSet<usize> = HashSet::new();
    let mut targets: Vec<Target> = Vec::new();
    // Targets whose every change was a conflict: their anchors are made again.
    let mut idle: Vec<(BufferId, Vec<usize>, LinesNow)> = Vec::new();
    for (dest, changes) in edits {
        let id = match &dest {
            Dest::File(path) => match ed.find_file_buffer(path) {
                Some(id) => id,
                None => ed.visit_file(path).map_err(nothing_applied)?,
            },
            Dest::Buffer(id) => *id,
        };
        let of = of_dest.get(&dest).cloned().unwrap_or_default();
        let now = wgrep_lines_now(ed, &lines, &of, id);
        // A file changed on disk since its buffer read it: every change to it is a
        // conflict, before any edit (R32).
        // spec: packages/wgrep#R32
        if ed.buffer_file(id).is_some() && ed.file_changed_since_visit(id) {
            conflicts.extend(changes.iter().map(|(i, _)| *i));
            idle.push((id, of, now));
            continue;
        }
        let leaf = ed.buf(id).map_err(nothing_applied)?;
        // By the target line each change goes to now.
        let mut by_line: BTreeMap<usize, Vec<(usize, Option<String>)>> = BTreeMap::new();
        for (i, new) in changes {
            let line = &lines[i];
            let Some(at) = now.get(&i).copied().flatten() else {
                conflicts.insert(i);
                continue;
            };
            let text = (at < leaf.len_lines())
                .then(|| leaf.substring(leaf.line_start(at), leaf.line_end(at)))
                .and_then(Result::ok);
            if text.as_deref() != Some(line.original.as_str()) {
                conflicts.insert(i);
                continue;
            }
            by_line.entry(at).or_default().push((i, new));
        }
        // Two changes of one target line: one edit, if they are the same edit, else
        // neither (R22). From the bottom up, so that the lines above keep their numbers.
        let mut checked = Vec::new();
        for (at, mut group) in by_line.into_iter().rev() {
            let (first, new) = group.remove(0);
            if group.is_empty() {
                checked.push(Change {
                    at,
                    line: first,
                    new,
                    also: Vec::new(),
                });
            } else if new.is_some() && group.iter().all(|(_, other)| *other == new) {
                checked.push(Change {
                    at,
                    line: first,
                    new,
                    also: group.into_iter().map(|(i, _)| i).collect(),
                });
            } else {
                conflicts.insert(first);
                conflicts.extend(group.into_iter().map(|(i, _)| i));
            }
        }
        if checked.is_empty() {
            idle.push((id, of, now));
            continue;
        }
        targets.push(Target {
            dest,
            id,
            changes: checked,
            now,
            before: TextSnapshot {
                text: leaf.text(),
                modified: leaf.is_modified(),
            },
        });
    }
    for (id, of, now) in &idle {
        wgrep_anchor_target(ed, buffer, *id, of, Some(now));
    }
    // Then every target's edits, one transaction each, as one change: if one fails,
    // those made are taken back and nothing is applied (spec/packages/model.md#R63).
    let edited = ed.edit_group(TxnSource::User, |ed| {
        targets.iter().try_for_each(|target| {
            ed.edit(target.id, TxnSource::User, None, |rec| {
                for change in &target.changes {
                    let at = change.at;
                    let leaf = rec.buffer();
                    let start = leaf.line_start(at);
                    let text_end = leaf.line_end(at);
                    let has_line_end = at + 1 < leaf.len_lines();
                    match &change.new {
                        Some(text) => {
                            rec.delete(start, text_end)?;
                            rec.insert(start, text)?;
                        }
                        None if has_line_end => {
                            let next = leaf.line_start(at + 1);
                            rec.delete(start, next)?;
                        }
                        // The last line, without a line end: the one before goes with it.
                        None => rec.delete(start.saturating_sub(1), text_end)?,
                    }
                }
                Ok(())
            })
            .map(|_| ())
        })
    });
    if let Err(error) = edited {
        for target in &targets {
            let of = of_dest.get(&target.dest).cloned().unwrap_or_default();
            wgrep_anchor_target(ed, buffer, target.id, &of, Some(&target.now));
        }
        wgrep_show_marks(ed, buffer, &conflicts);
        return Err(nothing_applied(error));
    }
    // Then the saves, in order. If one fails, it and the targets after it are taken
    // back (none of them is saved); those saved before stay applied.
    let mut committed = targets.len();
    let mut failure = None;
    for (k, target) in targets.iter().enumerate() {
        if ed.buffer_file(target.id).is_none() {
            continue;
        }
        // A save that would ask is a save that failed, never one applied (R32).
        if let Err(error) = ed.save_buffer_unasked(target.id) {
            committed = k;
            failure = Some((target.dest.clone(), error));
            break;
        }
    }
    for made in targets[committed..].iter().rev() {
        wgrep_restore(ed, made);
    }
    for target in &targets[committed..] {
        let of = of_dest.get(&target.dest).cloned().unwrap_or_default();
        wgrep_anchor_target(ed, buffer, target.id, &of, Some(&target.now));
    }
    let mut applied = 0;
    let mut files = 0;
    // What was applied: the lines whose edit is now their original, and those deleted.
    let mut done: Vec<(usize, Option<String>)> = Vec::new();
    for target in &targets[..committed] {
        applied += target.changes.len();
        files += 1;
        // The lines of the target move by the lines the edits above them added or took
        // (R9): by the sum of the edits above, found by a binary search over them.
        let mut steps: Vec<(usize, i64)> = Vec::new();
        let mut deleted: HashSet<usize> = HashSet::new();
        for change in &target.changes {
            done.push((change.line, change.new.clone()));
            for &i in &change.also {
                done.push((i, change.new.clone()));
            }
            let moved = match &change.new {
                Some(text) => text.matches('\n').count() as i64,
                None => {
                    deleted.insert(change.at);
                    -1
                }
            };
            if moved != 0 {
                steps.push((change.at, moved));
            }
        }
        steps.sort_unstable_by_key(|(at, _)| *at);
        let mut sums = Vec::with_capacity(steps.len() + 1);
        sums.push(0i64);
        for (_, moved) in &steps {
            sums.push(sums.last().copied().unwrap_or(0) + moved);
        }
        let moved_lines: LinesNow = target
            .now
            .iter()
            .map(|(&i, &at)| {
                let at = at.and_then(|at| {
                    if deleted.contains(&at) {
                        // Its line was deleted: by its own edit (it is gone below) or
                        // by another place's of the same line.
                        return None;
                    }
                    let above = steps.partition_point(|(step, _)| *step < at);
                    Some((at as i64 + sums[above]).max(0) as usize)
                });
                (i, at)
            })
            .collect();
        // The lines deleted leave the list (below): they get no anchor.
        let gone: HashSet<usize> = target
            .changes
            .iter()
            .filter(|c| c.new.is_none())
            .map(|c| c.line)
            .collect();
        let of: Vec<usize> = of_dest
            .get(&target.dest)
            .map(|of| of.iter().copied().filter(|i| !gone.contains(i)).collect())
            .unwrap_or_default();
        wgrep_anchor_target(ed, buffer, target.id, &of, Some(&moved_lines));
    }
    // What was applied is what the lines now stand for; deleted lines leave the list.
    let mut removed = Vec::new();
    if let Some(editable) = wgrep_mut(ed).exports.get_mut(&buffer) {
        *editable
            .counted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        for (i, new) in &done {
            let line = &mut editable.lines[*i];
            match new {
                Some(text) => {
                    line.original = text.clone();
                    line.lost = false;
                }
                None => {
                    line.gone = true;
                    line.delete = false;
                    line.anchor = None;
                    removed.push(*i);
                }
            }
        }
    }
    if !removed.is_empty() {
        // A deleted line leaves the list: its prefix, its text and its line end. The
        // line end before it stays, read-only, with the line it led into.
        let texts = wgrep_texts(ed, buffer);
        let leaf = ed.buf(buffer)?;
        let mut spans: Vec<(usize, usize)> = removed
            .iter()
            .filter_map(|i| {
                let (start, end, _) = texts.get(i)?;
                let line_start = leaf.line_start(leaf.line_of(*start));
                let past = if leaf.char_at(*end) == Some('\n') {
                    end + 1
                } else {
                    *end
                };
                Some((line_start, past))
            })
            .collect();
        spans.sort_by_key(|span| std::cmp::Reverse(span.0));
        ed.edit(buffer, TxnSource::Native, None, |rec| {
            for (start, end) in &spans {
                rec.set_prop(*start, *end, READ_ONLY_PROP, &Value::nil())?;
                rec.delete(*start, *end)?;
            }
            Ok(())
        })?;
    }
    wgrep_show_marks(ed, buffer, &conflicts);
    let mut message = format!(
        "wgrep: applied {applied} line{} in {files} file{}",
        if applied == 1 { "" } else { "s" },
        if files == 1 { "" } else { "s" },
    );
    if !conflicts.is_empty() {
        message.push_str(&format!(
            "; skipped {} that changed since the export (marked)",
            conflicts.len()
        ));
    }
    if let Some((dest, error)) = failure {
        let name = match &dest {
            Dest::File(path) => ed.abbreviate_path(path),
            Dest::Buffer(id) => ed.buffer_name(*id).unwrap_or("").to_owned(),
        };
        let later = targets.len() - committed - 1;
        message.push_str(&format!("; could not save {name}: {}; ", error.message));
        message.push_str(&match later {
            0 => "its edits were not applied".to_owned(),
            1 => "its edits and those of 1 more file were not applied".to_owned(),
            n => format!("its edits and those of {n} more files were not applied"),
        });
        return Err(WireError::new(error.kind, message));
    }
    // Every edit applied: nothing left to lose. Lines skipped as changed since the
    // export stay unsaved work (R29).
    if conflicts.is_empty() {
        ed.mark_saved(buffer);
    }
    ed.set_message(message);
    Ok(())
}

/// Take back the edits made in `target`, which is not saved: its text is what it was
/// before them, and it is unmodified again if it was.
fn wgrep_restore(ed: &mut Ed, target: &Target) {
    // Only the part that differs is replaced (spec/packages/model.md#R49).
    let _ = ed.restore_text(target.id, &target.before, TxnSource::User);
}

fn wgrep_abort(ed: &mut Ed, buffer: BufferId) -> Result<(), WireError> {
    let lines = wgrep_ref(ed)
        .and_then(|s| s.exports.get(&buffer))
        .map(|e| e.lines.clone())
        .ok_or_else(not_editable)?;
    let texts = wgrep_texts(ed, buffer);
    let mut back: Vec<(usize, usize, String)> = texts
        .iter()
        .filter_map(|(i, (start, end, text))| {
            let line = lines.get(*i)?;
            (!line.gone && *text != line.original).then(|| (*start, *end, line.original.clone()))
        })
        .collect();
    back.sort_by_key(|(start, _, _)| std::cmp::Reverse(*start));
    if !back.is_empty() {
        ed.edit(buffer, TxnSource::User, None, |rec| {
            for (start, end, text) in &back {
                rec.delete(*start, *end)?;
                rec.insert(*start, text)?;
            }
            Ok(())
        })?;
    }
    if let Some(editable) = wgrep_mut(ed).exports.get_mut(&buffer) {
        for line in &mut editable.lines {
            line.delete = false;
        }
    }
    wgrep_show_marks(ed, buffer, &HashSet::new());
    // Back as it was taken: nothing left to lose.
    ed.mark_saved(buffer);
    ed.set_message("wgrep: edits thrown away");
    Ok(())
}

fn wgrep_mark_deletion(ed: &mut Ed, buffer: BufferId) -> Result<(), WireError> {
    let point = ed.buf(buffer)?.point();
    let entry = ed
        .exported_entry_at(buffer, point)
        .ok_or_else(|| WireError::new(BAD_INPUT, "No line here"))?;
    let editable = wgrep_mut(ed)
        .exports
        .get_mut(&buffer)
        .ok_or_else(not_editable)?;
    let line = editable
        .lines
        .iter_mut()
        .find(|line| line.place.entry == entry && !line.gone)
        .ok_or_else(|| WireError::new(BAD_INPUT, "No line here"))?;
    line.delete = !line.delete;
    let delete = line.delete;
    *editable
        .counted
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    wgrep_show_marks(ed, buffer, &HashSet::new());
    ed.set_message(if delete {
        "wgrep: the file line is deleted when the edits are applied"
    } else {
        "wgrep: not deleted"
    });
    Ok(())
}

/// Draw the lines to delete, and `conflicts`, the lines skipped.
fn wgrep_show_marks(ed: &mut Ed, buffer: BufferId, conflicts: &HashSet<usize>) {
    ed.clear_ranges(buffer, WGREP_OWNER);
    let Some(lines) = wgrep_ref(ed)
        .and_then(|s| s.exports.get(&buffer))
        .map(|e| e.lines.clone())
    else {
        return;
    };
    let texts = wgrep_texts(ed, buffer);
    for (i, (start, end, _)) in &texts {
        let Some(line) = lines.get(*i) else {
            continue;
        };
        let face = if conflicts.contains(i) {
            WGREP_CONFLICT_FACE
        } else if line.delete {
            WGREP_DELETE_FACE
        } else {
            continue;
        };
        let _ = ed.add_range(
            buffer,
            *start,
            *end,
            WGREP_OWNER,
            Some(face),
            Value::Int(*i as i64),
        );
    }
}
