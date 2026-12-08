//! Lower a [`Song`] to an engine [`Project`] (the part of the format this
//! build can play) and report everything that was left out.

use crate::model::*;
use crate::validate::Issue;
use agb_dsp::{engine_status, is_numeric_param, EngineStatus};
use agb_engine::clock::ticks_per_step;
use agb_engine::schedule::default_to_tick;
use agb_engine::state::{refresh_head, validate_globals, validate_timeline};
use agb_protocol::{AgbError, ErrorCode};
use agb_score::timeline::{AutomationLane, AutomationMode, Change, LayerPatch, TimelineEntry};
use agb_score::{self as score, ParamValue, Pitch, Project};
use std::collections::BTreeMap;

/// Features this build plays. Anything else in `requires` is a refusal;
/// anything else that is merely used is skipped and reported.
pub const PLAYER_FEATURES: &[&str] = &["core", "automation", "sampler", "fx", "plugin", "voice", "expression"];

const MAX_CLIP_NOTES: usize = 200_000;
/// Loop-only songs with no declared length play one polymeter cycle, capped.
const MAX_AUTO_STEPS: u64 = 4096;

/// What the listener changed at play time (FORMAT.md §11.1).
#[derive(Clone, Debug, Default)]
pub struct PlayOptions {
    /// Semitones, applied to transposable tracks.
    pub transpose: i32,
    /// Absolute starting tempo; the tempo map is scaled by the same ratio.
    pub bpm: Option<f64>,
    /// Files of the package's assets on disk (asset id → path): samples and plug-in presets. A
    /// `sampler.multi` patch whose samples are not listed here cannot be played.
    pub samples: BTreeMap<String, String>,
}

pub struct Lowered {
    pub project: Project,
    /// Song length in ticks (declared or derived).
    pub length_ticks: u64,
    /// Parts of the file this player did not play.
    pub skipped: Vec<Issue>,
}

struct Voice {
    engine: String,
    preset: Option<String>,
    params: BTreeMap<String, ParamValue>,
}

fn flatten<'a>(p: &'a Patch, out: &mut Vec<&'a Patch>) {
    out.push(p);
    for f in &p.fallback {
        flatten(f, out);
    }
}

/// First candidate (the patch, then its fallbacks) this build can play.
/// The `zones` parameter of the sampler engine: the patch's zones with their
/// audio files resolved. `None` when a sample is not available.
fn sampler_zones(song: &Song, patch: &Patch, samples: &BTreeMap<String, String>) -> Option<String> {
    let mut zones = vec![];
    for z in &patch.zones {
        let path = samples.get(&z.sample)?;
        let root = z
            .root_pitch
            .as_ref()
            .or_else(|| song.assets.get(&z.sample).and_then(|a| a.root_pitch.as_ref()))
            .and_then(|p| p.to_midi().ok())
            .unwrap_or(60);
        let (lo, hi) = z.key_range.unwrap_or((0, 127));
        let (vel_lo, vel_hi) = z.vel_range.unwrap_or((0.0, 1.0));
        zones.push(serde_json::json!({
            "path": path, "lo": lo, "hi": hi, "root": root,
            "tuneCents": z.tune_cents.unwrap_or(0.0), "gainDb": z.gain_db.unwrap_or(0.0),
            "velLo": vel_lo, "velHi": vel_hi, "oneShot": z.one_shot,
            "start": z.start_frame.unwrap_or(0), "end": z.end_frame,
            "loopStart": z.loop_points.as_ref().map(|l| l.start_frame),
            "loopEnd": z.loop_points.as_ref().map(|l| l.end_frame),
            "rr": z.round_robin_group,
        }));
    }
    (!zones.is_empty()).then(|| serde_json::Value::Array(zones).to_string())
}

/// Engine parameters of a `plugin.vst3` patch, or why it cannot be played here.
fn plugin_params(pl: Option<&PluginRef>, files: &BTreeMap<String, String>, web: bool) -> Result<BTreeMap<String, ParamValue>, String> {
    let pl = pl.ok_or("the patch names no plug-in")?;
    let named;
    let pl = if web {
        // A web instrument (`plugin.web`): the engine knows it as `web:<id>`.
        named = PluginRef { name: format!("{}{}", agb_plugin::web::PREFIX, pl.name), uid: None, preset: None, ..pl.clone() };
        &named
    } else {
        pl
    };
    if !agb_plugin::available(&pl.name, pl.uid.as_deref()) {
        return Err(if web {
            format!("web instrument {:?} is not part of this player", &pl.name[agb_plugin::web::PREFIX.len()..])
        } else {
            format!("plug-in {:?} is not installed here", pl.name)
        });
    }
    if let Some(k) = agb_plugin::unknown_param(&pl.name, pl.uid.as_deref(), pl.params.keys())? {
        return Err(format!("plug-in {:?} has no parameter {k:?} (see `agb plugin info`)", pl.name));
    }
    let mut m = BTreeMap::new();
    m.insert("plugin".to_string(), ParamValue::Str(pl.name.clone()));
    if let Some(u) = &pl.uid {
        m.insert("uid".into(), ParamValue::Str(u.clone()));
    }
    if let Some(id) = &pl.preset {
        let path = files.get(id).ok_or_else(|| format!("the preset file {id:?} of plug-in {:?} is missing", pl.name))?;
        m.insert("preset".into(), ParamValue::Str(path.clone()));
    }
    for (k, v) in &pl.params {
        m.insert(format!("param.{k}"), ParamValue::Num(v.clamp(0.0, 1.0)));
    }
    Ok(m)
}

fn pick(song: &Song, patch: &Patch, samples: &BTreeMap<String, String>, why: &mut Option<String>) -> Option<(usize, Voice)> {
    let mut cands = vec![];
    flatten(patch, &mut cands);
    for (i, c) in cands.into_iter().enumerate() {
        let preset = c.preset.as_deref().and_then(agb_presets::get);
        if c.preset.is_some() && preset.is_none() {
            continue;
        }
        let Some(engine) = c.engine.clone().or_else(|| preset.map(|p| p.engine.clone())) else { continue };
        if engine == agb_plugin::web::ENGINE_ID {
            match plugin_params(c.plugin.as_ref(), samples, true) {
                Ok(params) => return Some((i, Voice { engine: agb_dsp::plugin::ENGINE_ID.into(), preset: None, params })),
                Err(e) => {
                    why.get_or_insert(e);
                    continue;
                }
            }
        }
        if engine_status(&engine) != EngineStatus::Available || preset.is_some_and(|p| p.engine != engine) {
            continue;
        }
        let mut params = c.params.clone();
        if engine == "sampler.multi" {
            let Some(zones) = sampler_zones(song, c, samples) else { continue };
            params.insert("zones".into(), ParamValue::Str(zones));
        }
        if engine == agb_dsp::plugin::ENGINE_ID {
            match plugin_params(c.plugin.as_ref(), samples, false) {
                Ok(m) => params = m,
                Err(e) => {
                    why.get_or_insert(e);
                    continue;
                }
            }
        }
        return Some((i, Voice { engine, preset: c.preset.clone(), params }));
    }
    None
}

/// The name the engine knows a controller or a modulation source by: `pitchBend`, `aftertouch`,
/// `cc<number>` (the mod wheel is controller 1, expression 11, the sustain pedal 64).
fn controller_name(name: Option<&str>, cc: Option<u8>) -> Option<String> {
    match (name, cc) {
        (Some("pitchBend"), _) => Some("pitchBend".into()),
        (Some("aftertouch"), _) => Some("aftertouch".into()),
        (Some("modWheel"), _) => Some("cc1".into()),
        (Some("expression"), _) => Some("cc11".into()),
        (Some("sustain"), _) => Some("cc64".into()),
        (Some(n), _) => n.strip_prefix("cc").and_then(|d| d.parse::<u8>().ok()).filter(|d| *d < 128).map(|d| format!("cc{d}")),
        (None, Some(n)) if n < 128 => Some(format!("cc{n}")),
        _ => None,
    }
}

/// A modulation source as the engine knows it, or `None` for one this build does not have.
fn source_name(source: &str) -> Option<String> {
    match source {
        "velocity" | "keytrack" | "pressure" | "timbre" => Some(source.into()),
        other => controller_name(Some(other), None),
    }
}

/// Tallies of what could not be done with the expression of a track's notes.
#[derive(Default)]
struct ExpressionLeft {
    release_velocity: usize,
    bend: usize,
    pressure: usize,
    timbre: usize,
}

/// What the engine is given of a note's expression; what is left out is counted in `left`.
fn note_expression(
    expression: Option<&Expression>,
    detune_cents: Option<f64>,
    release_velocity: Option<f64>,
    bends: bool,
    sources: &[String],
    left: &mut ExpressionLeft,
) -> Option<score::NoteExpression> {
    if release_velocity.is_some() {
        left.release_velocity += 1;
    }
    let mut out = score::NoteExpression::default();
    let detune = detune_cents.filter(|d| *d != 0.0 && d.is_finite());
    let sorted = |points: &[Pt]| {
        let mut v: Vec<Pt> = points.iter().copied().filter(|p| p.1.is_finite()).collect();
        v.sort_by_key(|p| p.0);
        v
    };
    if let Some(x) = expression {
        if bends {
            out.bend = sorted(&x.bend);
        }
        if !x.pressure.is_empty() {
            if sources.iter().any(|s| s == "pressure") {
                out.pressure = sorted(&x.pressure);
            } else {
                left.pressure += 1;
            }
        }
        if !x.timbre.is_empty() {
            if sources.iter().any(|s| s == "timbre") {
                out.timbre = sorted(&x.timbre);
            } else {
                left.timbre += 1;
            }
        }
    }
    if bends {
        out.detune_cents = detune.unwrap_or(0.0);
    } else if detune.is_some() || expression.is_some_and(|x| !x.bend.is_empty()) {
        left.bend += 1;
    }
    (out != score::NoteExpression::default()).then_some(out)
}

fn shifted(p: &Pitch, shift: i32) -> Option<u8> {
    let m = p.to_midi().ok()? as i32 + shift;
    (0..=127).contains(&m).then_some(m as u8)
}

pub fn lower(song: &Song, opts: &PlayOptions) -> Result<Lowered, AgbError> {
    let unsupported: Vec<&str> =
        song.requires.iter().map(String::as_str).filter(|f| !PLAYER_FEATURES.contains(f)).collect();
    if !unsupported.is_empty() {
        return Err(AgbError::new(
            ErrorCode::UnsupportedInPhase,
            format!("the song requires {unsupported:?}, which this player does not support (it plays {PLAYER_FEATURES:?})"),
        ));
    }
    let tps = ticks_per_step(song.time.ppqn, song.time.steps_per_quarter)
        .ok_or_else(|| AgbError::new(ErrorCode::SchemaViolation, "time: ppqn must be a multiple of stepsPerQuarter"))?;

    let mut skipped: Vec<Issue> = vec![];
    let mut skip = |code: &'static str, path: String, message: String| skipped.push(Issue { code, path, message });

    let scale = opts.bpm.map_or(1.0, |b| b / song.time.bpm);
    let bpm = |b: f64| (b * scale).clamp(20.0, 400.0);

    let mut p = Project {
        name: song.meta.title.clone(),
        tempo_bpm: bpm(song.time.bpm),
        ppqn: song.time.ppqn,
        steps_per_quarter: song.time.steps_per_quarter,
        master_gain_db: song.master.gain_db,
        master_limiter: song.master.limiter,
        seed: song.seed,
        transpose: opts.transpose.clamp(-24, 24),
        tempo_map: song.time.tempo_map.iter().map(|t| score::TempoPoint { tick: t.tick, bpm: bpm(t.bpm) }).collect(),
        ..Project::default()
    };

    let mut genesis = vec![];
    let mut at_zero = vec![]; // clips + automation
    let mut gated: Vec<(u64, Change)> = vec![];
    let mut end = 0u64; // furthest explicit position
    let mut clip_notes = 0usize;

    for (ti, tr) in song.tracks.iter().enumerate() {
        let tp = format!("tracks[{ti}]");
        let Some(patch) = song.patches.get(&tr.patch) else {
            return Err(AgbError::new(ErrorCode::SchemaViolation, format!("{tp}: unknown patch {:?}", tr.patch)));
        };
        let mut why = None;
        let Some((cand, voice)) = pick(song, patch, &opts.samples, &mut why) else {
            skip(
                "PATCH_UNPLAYABLE",
                tp,
                format!(
                    "track {:?} is silent: patch {:?} (engine {}) and its fallbacks cannot be played by this build",
                    tr.id,
                    tr.patch,
                    patch.engine.as_deref().unwrap_or("?")
                ),
            );
            continue;
        };
        if cand > 0 {
            skip(
                "PATCH_FALLBACK",
                tp.clone(),
                match why {
                    Some(why) => format!("track {:?}: {why}, playing fallback {} ({})", tr.id, cand, voice.engine),
                    None => format!("track {:?}: engine {} is not available, playing fallback {} ({})", tr.id, patch.engine.as_deref().unwrap_or("?"), cand, voice.engine),
                },
            );
        }
        if tr.pan != 0.0 {
            skip("PAN", tp.clone(), "pan ignored: the engine renders mono".into());
        }
        // Track effects: the ones this build has are passed on, the others are reported.
        let mut chain = vec![];
        for (fi, f) in tr.fx.iter().enumerate() {
            if f.fx_type == agb_dsp::plugin::ENGINE_ID {
                // { "plugin", "uid", "preset": asset id, "values": { title: 0…1 } }
                let name = f.params.get("plugin").and_then(|v| v.as_str()).unwrap_or("");
                let uid = f.params.get("uid").and_then(|v| v.as_str());
                let preset = f.params.get("preset").and_then(|v| v.as_str());
                let file = preset.map(|id| opts.samples.get(id));
                if f.bypass {
                } else if !agb_plugin::available(name, uid) || file == Some(None) {
                    skip("FX", format!("{tp}.fx[{fi}]"), format!("plug-in {name:?} is not installed here: the effect is left out"));
                } else {
                    let mut params = f.params.clone();
                    if let Some(Some(path)) = file {
                        params.insert("preset".into(), serde_json::json!(path));
                    }
                    chain.push(serde_json::json!({ "type": f.fx_type, "params": params }));
                }
            } else if agb_dsp::fx::FX_TYPES.contains(&f.fx_type.as_str()) {
                chain.push(serde_json::json!({ "type": f.fx_type, "params": f.params, "bypass": f.bypass }));
            } else {
                skip("FX", format!("{tp}.fx[{fi}]"), format!("effect {:?} not rendered (this player has {:?})", f.fx_type, agb_dsp::fx::FX_TYPES));
            }
        }
        // The modulation matrix of the patch that plays (the patch itself or one of its fallbacks).
        let playing = {
            let mut cands = vec![];
            flatten(patch, &mut cands);
            cands[cand]
        };
        let bends = agb_dsp::bends(&voice.engine);
        let live = agb_dsp::modulates_live(&voice.engine);
        let mut routes: Vec<score::ModRoute> = vec![];
        for (mi, m) in playing.modulation.iter().enumerate() {
            let mp = format!("patches.{}.modulation[{mi}]", tr.patch);
            let Some(source) = source_name(&m.source) else {
                skip("MODULATION", mp, format!("source {:?} not rendered (this player has velocity, keytrack, pressure, timbre, aftertouch, pitchBend, modWheel, expression, sustain and cc<number>)", m.source));
                continue;
            };
            if !is_numeric_param(&voice.engine, &m.param) || matches!(voice.engine.as_str(), agb_dsp::plugin::ENGINE_ID | agb_dsp::voice::ENGINE_ID) {
                skip("MODULATION", mp, format!("{:?} is not a numeric parameter of {} that this player can modulate", m.param, voice.engine));
                continue;
            }
            if !m.amount.is_finite() {
                continue;
            }
            if !live && source != "velocity" && source != "keytrack" {
                skip("MODULATION", mp, format!("{} → {}: {} reads its parameters when a note starts, so the source is followed from note to note, not while a note sounds", m.source, m.param, voice.engine));
            }
            routes.push(score::ModRoute { source, param: m.param.clone(), amount: m.amount });
        }
        let sources: Vec<String> = routes.iter().map(|r| r.source.clone()).collect();
        let mut lanes: Vec<score::ControllerLane> = vec![];
        for (ci, c) in tr.controllers.iter().enumerate() {
            let cp = format!("{tp}.controllers[{ci}]");
            let Some(name) = controller_name(c.name.as_deref(), c.cc) else {
                skip("CONTROLLERS", cp, format!("controller {:?} not rendered (this player has pitchBend, modWheel, expression, sustain, aftertouch and cc 0–127)", c.name.as_deref().unwrap_or("?")));
                continue;
            };
            let used = match name.as_str() {
                "pitchBend" => bends || sources.iter().any(|s| s == "pitchBend"),
                // without a curve of its own a note takes its pressure from the aftertouch, its timbre from controller 74
                "aftertouch" => sources.iter().any(|s| s == "aftertouch" || s == "pressure"),
                "cc74" => sources.iter().any(|s| s == "cc74" || s == "timbre"),
                other => sources.iter().any(|s| s == other),
            };
            if !used {
                let why = if name == "pitchBend" { format!("{} has no pitch to bend", voice.engine) } else { format!("no modulation route of patch {:?} has it as its source", tr.patch) };
                skip("CONTROLLERS", cp, format!("controller {name} has no effect: {why}"));
                continue;
            }
            let mut points: Vec<Pt> = c.points.iter().copied().filter(|p| p.1.is_finite()).collect();
            points.sort_by_key(|p| p.0);
            match lanes.iter_mut().find(|l| l.controller == name) {
                Some(_) => skip("CONTROLLERS", cp, format!("controller {name} has more than one lane: the first is played")),
                None => lanes.push(score::ControllerLane { controller: name, points }),
            }
        }

        // Transposition is applied by the engine at scheduling time, so it can change while playing.
        let shift = 0;
        let mut dropped = 0usize;
        let mut left = ExpressionLeft::default();

        let mut t = score::Track::new(tr.id.clone());
        t.engine_id = voice.engine.clone();
        t.preset_id = voice.preset.clone();
        t.params = voice.params.clone();
        t.gain_db = tr.gain_db;
        t.mute = tr.mute;
        t.transposable = Some(tr.transposable.unwrap_or(!voice.engine.starts_with("drum.")));
        t.fx = chain;
        t.modulation = routes;
        t.controllers = lanes;

        for l in &tr.loops {
            let mut notes: Vec<score::Note> = vec![];
            for n in &l.notes {
                let expression = note_expression(n.expression.as_ref(), n.detune_cents, n.release_velocity, bends, &sources, &mut left);
                match shifted(&n.pitch, shift) {
                    Some(m) => notes.push(score::Note {
                        step: n.step,
                        pitch: Pitch::Midi(m),
                        dur_steps: n.dur_steps,
                        velocity: n.velocity,
                        lyric: n.lyric.clone(),
                        expression,
                    }),
                    None => dropped += 1,
                }
            }
            if notes.is_empty() && l.notes.is_empty() {
                for (i, on) in l.steps.iter().flatten().enumerate() {
                    if *on == 1 {
                        match shifted(&Pitch::Midi(36), shift) {
                            Some(m) => notes.push(score::Note { step: i as u32, pitch: Pitch::Midi(m), dur_steps: 1, velocity: 0.8, lyric: None, expression: None }),
                            None => dropped += 1,
                        }
                    }
                }
            }
            let from = l.from_tick.unwrap_or(0);
            if from == 0 {
                let mut layer = score::Layer::new(l.id.clone());
                layer.length_steps = l.length_steps;
                layer.phase_offset_steps = l.phase_offset_steps;
                layer.mute = l.mute;
                layer.gain_db = l.gain_db;
                layer.notes = Some(notes);
                t.layers.push(layer);
            } else {
                gated.push((
                    from,
                    Change::UpsertLayer {
                        patch: LayerPatch {
                            track_id: tr.id.clone(),
                            layer_id: l.id.clone(),
                            length_steps: Some(l.length_steps),
                            phase_offset_steps: Some(l.phase_offset_steps),
                            mute: Some(l.mute),
                            gain_db: Some(l.gain_db),
                            notes: Some(notes),
                            ..Default::default()
                        },
                    },
                ));
            }
            if let Some(to) = l.to_tick {
                end = end.max(to);
                gated.push((
                    to,
                    Change::UpsertLayer {
                        patch: LayerPatch {
                            track_id: tr.id.clone(),
                            layer_id: l.id.clone(),
                            mute: Some(true),
                            ..Default::default()
                        },
                    },
                ));
            }
        }
        genesis.push(Change::PutTrack { track: t });

        for (ci, c) in tr.clips.iter().enumerate() {
            if c.midi.is_some() {
                skip("MIDI_FILE", format!("{tp}.clips[{ci}]"), "Standard MIDI File clips are not read yet".into());
            }
            let mut notes = vec![];
            for rep in 0..c.repeat.max(1) as u64 {
                let base = c.at_tick + rep * c.length_ticks.unwrap_or(0);
                for n in &c.notes {
                    if c.length_ticks.is_some_and(|len| n.tick >= len) {
                        continue;
                    }
                    // what is left out is counted once, not once per repeat
                    let mut again = ExpressionLeft::default();
                    let expression =
                        note_expression(n.expression.as_ref(), n.detune_cents, n.release_velocity, bends, &sources, if rep == 0 { &mut left } else { &mut again });
                    match shifted(&n.pitch, shift) {
                        Some(m) => {
                            end = end.max(base + n.tick + n.dur_ticks);
                            notes.push(score::ClipNote {
                                tick: base + n.tick,
                                pitch: Pitch::Midi(m),
                                dur_ticks: n.dur_ticks,
                                velocity: Some(n.velocity),
                                lyric: n.lyric.clone(),
                                expression,
                            });
                        }
                        None => dropped += 1,
                    }
                }
                if let Some(len) = c.length_ticks {
                    end = end.max(base + len);
                }
            }
            clip_notes += notes.len();
            if clip_notes > MAX_CLIP_NOTES {
                return Err(AgbError::new(ErrorCode::BudgetExceeded, format!("more than {MAX_CLIP_NOTES} clip notes")));
            }
            if !notes.is_empty() {
                at_zero.push(Change::Clip { track_id: tr.id.clone(), notes });
            }
        }

        for (ai, a) in tr.automation.iter().enumerate() {
            let ap = format!("{tp}.automation[{ai}]");
            let Some(param) = a.target.strip_prefix("patch.") else {
                skip("AUTOMATION_TARGET", ap, format!("target {:?} not rendered (only patch.* is)", a.target));
                continue;
            };
            if !is_numeric_param(&voice.engine, param) {
                skip("AUTOMATION_TARGET", ap, format!("{param:?} is not a numeric parameter of {}", voice.engine));
                continue;
            }
            let lane = |mode, from_tick, to_tick, from, to| Change::Automation {
                lane: AutomationLane { track_id: tr.id.clone(), param: param.to_string(), mode, from_tick, to_tick, from, to },
            };
            for (i, pt) in a.points.iter().enumerate() {
                end = end.max(pt.tick());
                if i == 0 {
                    at_zero.push(lane(AutomationMode::Step, pt.tick(), pt.tick(), pt.value(), pt.value()));
                } else {
                    let prev = &a.points[i - 1];
                    let mode = match pt.curve() {
                        Curve::Linear => AutomationMode::Ramp,
                        Curve::Step => AutomationMode::Step,
                    };
                    at_zero.push(lane(mode, prev.tick(), pt.tick(), prev.value(), pt.value()));
                }
            }
        }

        if dropped > 0 {
            skip("PITCH_RANGE", tp.clone(), format!("{dropped} note(s) left MIDI range 0..=127 after transposing by {shift}"));
        }
        if left.bend > 0 {
            skip("EXPRESSION", tp.clone(), format!("{} note(s) carry a bend or detune that is not rendered: {} has no pitch to bend", left.bend, voice.engine));
        }
        for (n, what) in [(left.pressure, "pressure"), (left.timbre, "timbre")] {
            if n > 0 {
                skip("EXPRESSION", tp.clone(), format!("{n} note(s) carry a {what} curve that has no effect: no modulation route of patch {:?} has {what} as its source", tr.patch));
            }
        }
        if left.release_velocity > 0 {
            skip("EXPRESSION", tp, format!("{} note(s) carry a release velocity that is not rendered", left.release_velocity));
        }
    }

    if !song.master.fx.is_empty() {
        skip("FX", "master.fx".into(), format!("{} master effect(s) not rendered", song.master.fx.len()));
    }
    if !song.master.automation.is_empty() {
        skip("AUTOMATION_TARGET", "master.automation".into(), "master automation not rendered".into());
    }
    if let Some(o) = &song.overlay {
        let on = o.layers.iter().filter(|l| l.enabled).count();
        if on > 0 {
            skip("OVERLAY", "overlay".into(), format!("{on} frequency layer(s) not rendered offline (they are produced by the live player)"));
        }
    }
    if (song.tuning.a4_hz - 440.0).abs() > 1e-9 {
        skip("TUNING", "tuning.a4Hz".into(), format!("rendered at A4 = 440 Hz, not {}", song.tuning.a4_hz));
    }

    // ---- timeline ----
    let mut rev = 0u64;
    let mut push = |p: &mut Project, tick: u64, changes: Vec<Change>| {
        p.timeline.push(TimelineEntry { revision: rev, command_id: format!("song.{rev}"), effective_tick: tick, changes });
        rev += 1;
    };
    push(&mut p, 0, genesis);
    if !at_zero.is_empty() {
        push(&mut p, 0, at_zero);
    }
    gated.sort_by_key(|g| g.0);
    for (tick, change) in gated {
        push(&mut p, tick, vec![change]);
    }
    p.revision = rev - 1;
    refresh_head(&mut p);
    validate_globals(&p)?;
    validate_timeline(&p, 0)?;

    // ---- length ----
    for s in &song.sections {
        end = end.max(s.to_tick);
    }
    let length_ticks = match song.time.length_ticks {
        Some(l) => l,
        None if end > 0 => end,
        None => {
            let cycle = default_to_tick(&p);
            let cap = MAX_AUTO_STEPS * tps;
            if cycle > cap {
                skipped.push(Issue {
                    code: "LENGTH",
                    path: "time.lengthTicks".into(),
                    message: format!("no lengthTicks: one polymeter cycle is {cycle} ticks, playing the first {cap}"),
                });
            }
            cycle.clamp(tps, cap)
        }
    };
    Ok(Lowered { project: p, length_ticks, skipped })
}
