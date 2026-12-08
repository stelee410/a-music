//! Voice interface (SPEC §9.3) and P0 synthesis (`synth.waveform`, §9.4).

pub mod common;
pub mod detmath;
pub mod drum808;
pub mod fm;
pub mod fx;
pub mod modal;
pub mod plugin;
pub mod sampler;
pub mod subtractive;
pub mod voice;
pub mod waveform;

use schemars::JsonSchema;
use serde::Serialize;

pub use agb_score::ParamValue;
pub use drum808::{DrumParams, DrumVoice};
pub use fm::{FmParams, FmVoice};
pub use modal::{ModalParams, ModalVoice};
pub use plugin::PluginParams;
pub use voice::VoiceParams;
pub use sampler::{SamplerParams, SamplerVoice};
pub use subtractive::{SubParams, SubVoice};
pub use waveform::{Wave, WaveformParams, WaveformVoice};
use std::collections::BTreeMap;

/// Version tag of the DSP code; part of the render determinism key (§10.2 item 4).
pub const ENGINE_VERSION: &str = "agb-dsp/0.6.0";

/// Parameter metadata (§9.3 ParamMeta).
#[derive(Serialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ParamMeta {
    pub path: &'static str,
    pub unit: &'static str,
    pub kind: ParamKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    pub default: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub safe_max: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<&'static str>>,
}

#[derive(Serialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ParamKind {
    Continuous,
    Discrete,
}

/// Logical voice interface (§9.3). Rendering *adds* into a mono buffer.
pub trait Voice {
    fn note_on(&mut self, pitch: u8, velocity: f32, tick: u64);
    fn note_off(&mut self, pitch: u8, tick: u64);
    fn set_param(&mut self, path: &str, value: &ParamValue) -> Result<(), String>;
    /// Add `out.len()` samples into `out` (mono interleaved = 1 channel).
    fn render(&mut self, out: &mut [f32]);
    fn reset(&mut self);
    fn is_active(&self) -> bool;
    /// Current envelope level × amplitude (used by `quietest` steal).
    fn level(&self) -> f32;
    fn describe_params(&self) -> Vec<ParamMeta>;
    /// Voices in the same choke group on one track can cut each other (hats).
    fn choke_group(&self) -> Option<u8> {
        None
    }
    /// Whether this voice, when started, silences others in its choke group.
    fn chokes_others(&self) -> bool {
        false
    }
    /// The note's own velocity (0…1), given before `note_on`. `note_on` receives the amplitude, which
    /// also carries the track's and the layer's gain; an engine that chooses between samples by how
    /// hard the note is played needs the velocity itself.
    fn set_velocity(&mut self, _velocity: f32) {}
    /// Bend the pitch of the note by `semitones` from now on (FORMAT.md §7.4), also before
    /// `note_on`. Engines without a pitch to bend ignore it; see [`bends`].
    fn set_bend(&mut self, _semitones: f64) {}
    /// A parameter moved by the modulation matrix while the note sounds. Like `set_param`, except
    /// that engines listed by [`modulates_live`] also follow a `gainDb` that changes mid-note.
    fn set_mod_param(&mut self, path: &str, value: &ParamValue) -> Result<(), String> {
        self.set_param(path, value)
    }
}

/// Whether the voices of `engine_id` follow [`Voice::set_bend`].
pub fn bends(engine_id: &str) -> bool {
    matches!(engine_id, "synth.waveform" | "synth.subtractive" | "synth.moogish" | "synth.fm" | "synth.modal" | "sampler.multi")
}

/// Whether a parameter of `engine_id` that changes while a note sounds is heard at once. The other
/// engines read their parameters when the note starts.
pub fn modulates_live(engine_id: &str) -> bool {
    matches!(engine_id, "synth.waveform" | "synth.subtractive" | "synth.moogish")
}

/// Resolved parameters of any available engine.
#[derive(Clone, Debug, PartialEq)]
pub enum EngineParams {
    Waveform(WaveformParams),
    Subtractive(SubParams),
    Drum808(DrumParams),
    Modal(ModalParams),
    Fm(FmParams),
    Sampler(SamplerParams),
    /// Played by a VST 3 plug-in: the renderer sends it the notes.
    Plugin(PluginParams),
    /// Sung by a simulated voice: the renderer gives it the notes and their lyrics.
    Voice(VoiceParams),
}

impl EngineParams {
    pub fn defaults(engine_id: &str) -> Option<Self> {
        Some(match engine_id {
            "synth.waveform" => EngineParams::Waveform(WaveformParams::default()),
            "synth.subtractive" => EngineParams::Subtractive(SubParams::new(false)),
            "synth.moogish" => EngineParams::Subtractive(SubParams::new(true)),
            "drum.analog808style" => EngineParams::Drum808(DrumParams::default()),
            "synth.modal" => EngineParams::Modal(ModalParams::default()),
            "synth.fm" => EngineParams::Fm(FmParams::default()),
            "sampler.multi" => EngineParams::Sampler(SamplerParams::default()),
            plugin::ENGINE_ID => EngineParams::Plugin(PluginParams::default()),
            voice::ENGINE_ID => EngineParams::Voice(VoiceParams::default()),
            _ => return None,
        })
    }

    pub fn describe(engine_id: &str) -> Option<Vec<ParamMeta>> {
        Some(match engine_id {
            "synth.waveform" => waveform::describe_params(),
            "synth.subtractive" => SubParams::describe(false),
            "synth.moogish" => SubParams::describe(true),
            "drum.analog808style" => DrumParams::describe(),
            "synth.modal" => ModalParams::describe(),
            "synth.fm" => FmParams::describe(),
            "sampler.multi" => SamplerParams::describe(),
            plugin::ENGINE_ID => PluginParams::describe(),
            voice::ENGINE_ID => VoiceParams::describe(),
            _ => return None,
        })
    }

    pub fn set(&mut self, path: &str, v: &ParamValue) -> Result<(), String> {
        match self {
            EngineParams::Waveform(p) => p.set(path, v),
            EngineParams::Subtractive(p) => p.set(path, v),
            EngineParams::Drum808(p) => p.set(path, v),
            EngineParams::Modal(p) => p.set(path, v),
            EngineParams::Fm(p) => p.set(path, v),
            EngineParams::Sampler(p) => p.set(path, v),
            EngineParams::Plugin(p) => p.set(path, v),
            EngineParams::Voice(p) => p.set(path, v),
        }
    }

    /// The value of a numeric parameter, with its range.
    pub fn get_num(&self, path: &str) -> Option<(f64, f64, f64)> {
        let n = match self {
            EngineParams::Waveform(p) => {
                let v = match path {
                    "osc.pulseWidth" => p.pulse_width,
                    "amp.attackMs" => p.attack_ms,
                    "amp.decayMs" => p.decay_ms,
                    "amp.sustain" => p.sustain,
                    "amp.releaseMs" => p.release_ms,
                    "gainDb" => p.gain_db,
                    _ => return None,
                };
                let m = waveform::describe_params().into_iter().find(|m| m.path == path)?;
                return Some((v, m.min?, m.max?));
            }
            EngineParams::Subtractive(p) => &p.n,
            EngineParams::Drum808(p) => &p.n,
            EngineParams::Modal(p) => &p.n,
            EngineParams::Fm(p) => &p.n,
            EngineParams::Sampler(p) => &p.n,
            EngineParams::Plugin(_) | EngineParams::Voice(_) => return None,
        };
        let i = n.index(path)?;
        Some((n.v[i], n.table[i].2, n.table[i].3))
    }

    /// Engine defaults overlaid by each map in order.
    pub fn resolve(engine_id: &str, layers: &[&BTreeMap<String, ParamValue>]) -> Result<Self, String> {
        let mut p = Self::defaults(engine_id).ok_or_else(|| format!("engine {engine_id} not available"))?;
        for m in layers {
            for (k, v) in *m {
                p.set(k, v)?;
            }
        }
        Ok(p)
    }

    pub fn make_voice(&self, sample_rate: u32, seed: u64) -> Box<dyn Voice> {
        match self {
            EngineParams::Waveform(p) => Box::new(WaveformVoice::new(p.clone(), sample_rate, seed)),
            EngineParams::Subtractive(p) => Box::new(SubVoice::new(p.clone(), sample_rate, seed)),
            EngineParams::Drum808(p) => Box::new(DrumVoice::new(p.clone(), sample_rate, seed)),
            EngineParams::Modal(p) => Box::new(ModalVoice::new(p.clone(), sample_rate, seed)),
            EngineParams::Fm(p) => Box::new(FmVoice::new(p.clone(), sample_rate, seed)),
            EngineParams::Sampler(p) => Box::new(SamplerVoice::new(p.clone(), sample_rate, seed)),
            EngineParams::Plugin(_) | EngineParams::Voice(_) => Box::new(plugin::SilentVoice),
        }
    }
}

/// Whether `path` is a numeric (automatable) parameter of `engine_id`.
pub fn is_numeric_param(engine_id: &str, path: &str) -> bool {
    EngineParams::describe(engine_id)
        .is_some_and(|m| m.iter().any(|p| p.path == path && p.kind == ParamKind::Continuous))
}

/// Engine availability in this build (§9.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineStatus {
    Available,
    /// Known engine, planned for a later phase (e.g. "P1").
    Planned(&'static str),
    Unknown,
}

pub fn engine_status(engine_id: &str) -> EngineStatus {
    match engine_id {
        "synth.waveform" | "drum.analog808style" | "synth.subtractive" | "synth.moogish" | "synth.modal" | "synth.fm" | "sampler.multi" | plugin::ENGINE_ID | voice::ENGINE_ID => {
            EngineStatus::Available
        }
        "drum.pcm707style" => EngineStatus::Planned("P1 (needs a licensed PCM kit)"),
        "synth.wavetable" | "synth.pluck_mathrock" => EngineStatus::Planned("P2"),
        "synth.granular" => EngineStatus::Planned("P2-P3"),
        _ => EngineStatus::Unknown,
    }
}

/// All engine ids known to the spec, with status.
pub fn known_engines() -> Vec<(&'static str, EngineStatus)> {
    [
        "synth.waveform",
        "drum.analog808style",
        "drum.pcm707style",
        "synth.subtractive",
        "synth.moogish",
        "synth.wavetable",
        "synth.fm",
        "synth.granular",
        "synth.pluck_mathrock",
        "synth.modal",
        "sampler.multi",
        plugin::ENGINE_ID,
        voice::ENGINE_ID,
    ]
    .into_iter()
    .map(|e| (e, engine_status(e)))
    .collect()
}

#[cfg(test)]
mod engine_tests {
    use super::*;

    fn play(engine: &str, pitch: u8, on: usize, total: usize) -> Vec<f32> {
        let p = EngineParams::defaults(engine).unwrap();
        let mut v = p.make_voice(48000, 3);
        v.note_on(pitch, 0.9, 0);
        let mut b = vec![0.0f32; total];
        v.render(&mut b[..on]);
        v.note_off(pitch, 0);
        v.render(&mut b[on..]);
        assert!(!v.is_active(), "{engine}/{pitch} should finish");
        b
    }

    #[test]
    fn engines_sound_bounded_and_finish() {
        for (engine, pitches) in [
            ("synth.subtractive", vec![36u8, 60, 84]),
            ("synth.moogish", vec![28, 48, 72]),
            ("synth.fm", vec![28, 60, 96]),
            ("drum.analog808style", vec![35, 36, 37, 38, 39, 42, 46, 41, 50, 49, 51, 53, 54, 56, 60, 61, 62, 63, 64, 70, 75, 99]),
        ] {
            for p in pitches {
                let b = play(engine, p, 9600, 9600 + 48000 * 6);
                let peak = b.iter().fold(0f32, |a, x| a.max(x.abs()));
                assert!(peak > 0.01 && peak < 1.5, "{engine}/{p} peak {peak}");
                assert!(b.iter().all(|x| x.is_finite()));
            }
        }
    }

    #[test]
    fn resolve_and_validate() {
        let mut m = BTreeMap::new();
        m.insert("filter.cutoffHz".to_string(), ParamValue::Num(400.0));
        assert!(EngineParams::resolve("synth.moogish", &[&m]).is_ok());
        m.insert("filter.type".to_string(), ParamValue::Str("hp".into()));
        assert!(EngineParams::resolve("synth.moogish", &[&m]).is_err(), "moogish has no filter.type");
        assert!(EngineParams::resolve("synth.subtractive", &[&m]).is_ok());
        assert!(is_numeric_param("synth.subtractive", "filter.cutoffHz"));
        assert!(!is_numeric_param("synth.subtractive", "osc.wave"));
        assert!(is_numeric_param("drum.analog808style", "bd.decayMs"));
    }

    /// The fundamental of a steady tone: the lag at which it is most like itself.
    fn fundamental(b: &[f32]) -> f64 {
        let (lo, hi) = (48000 / 2000, 48000 / 60);
        let ac: Vec<f64> = (0..=hi + 1).map(|lag| b[..b.len() - hi - 1].iter().zip(&b[lag..]).map(|(x, y)| (*x * *y) as f64).sum()).collect();
        let top = ac[lo..=hi].iter().cloned().fold(f64::MIN, f64::max);
        let lag = (lo + 1..hi).find(|&l| ac[l] > 0.95 * top && ac[l] >= ac[l - 1] && ac[l] >= ac[l + 1]).unwrap();
        let (x, y, z) = (ac[lag - 1], ac[lag], ac[lag + 1]);
        48000.0 / (lag as f64 + 0.5 * (x - z) / (x - 2.0 * y + z))
    }

    /// FORMAT.md §7.4: a bend moves the pitch of every pitched engine by its semitones, before the
    /// note starts and while it sounds; the drums have no pitch to bend.
    #[test]
    fn a_bend_moves_the_pitch() {
        for engine in ["synth.waveform", "synth.subtractive", "synth.moogish", "synth.fm", "synth.modal"] {
            assert!(bends(engine));
            let mut p = EngineParams::defaults(engine).unwrap();
            if engine == "synth.modal" {
                p.set("model", &ParamValue::Str("fork".into())).unwrap();
            }
            let tone = |before: f64, during: f64| {
                let mut v = p.make_voice(48000, 3);
                v.set_bend(before);
                v.note_on(57, 0.9, 0); // 220 Hz
                let mut b = vec![0.0f32; 24000];
                v.render(&mut b[..12000]);
                v.set_bend(during);
                v.render(&mut b[12000..]);
                (fundamental(&b[2400..12000]), fundamental(&b[14400..]))
            };
            let semitones = |hz: f64| 12.0 * (hz / 220.0).log2();
            let (a, b) = tone(0.0, 2.0);
            assert!(semitones(a).abs() < 0.03 && (semitones(b) - 2.0).abs() < 0.03, "{engine}: {a} Hz then {b} Hz");
            let (a, b) = tone(-5.0, 0.5);
            assert!((semitones(a) + 5.0).abs() < 0.03 && (semitones(b) - 0.5).abs() < 0.03, "{engine}: {a} Hz then {b} Hz");
        }
        assert!(!bends("drum.analog808style"));
        let p = EngineParams::defaults("drum.analog808style").unwrap();
        let hit = |bend: f64| {
            let mut v = p.make_voice(48000, 3);
            v.set_bend(bend);
            v.note_on(36, 0.9, 0);
            let mut b = vec![0.0f32; 4800];
            v.render(&mut b);
            b
        };
        assert_eq!(hit(0.0), hit(7.0));
    }

    /// A voice that is not bent or modulated is the voice it was before there were bends.
    #[test]
    fn no_bend_changes_nothing() {
        for engine in ["synth.waveform", "synth.subtractive", "synth.moogish", "synth.fm", "synth.modal"] {
            let p = EngineParams::defaults(engine).unwrap();
            let play = |touch: bool| {
                let mut v = p.make_voice(48000, 3);
                if touch {
                    v.set_bend(0.0);
                }
                v.note_on(64, 0.8, 0);
                let mut b = vec![0.0f32; 9600];
                v.render(&mut b);
                b
            };
            assert_eq!(play(false), play(true), "{engine}");
        }
    }

    /// The modulation matrix can move `gainDb` while a note sounds on the engines that follow their
    /// parameters live; plain `set_param` (automation) keeps meaning "from the next note on".
    #[test]
    fn modulated_gain_is_followed_while_a_note_sounds() {
        for engine in ["synth.waveform", "synth.subtractive", "synth.moogish"] {
            assert!(modulates_live(engine));
            let mut p = EngineParams::defaults(engine).unwrap();
            p.set("amp.sustain", &ParamValue::Num(1.0)).unwrap();
            p.set("amp.decayMs", &ParamValue::Num(0.0)).unwrap();
            let (base, lo, hi) = p.get_num("gainDb").unwrap();
            assert!(lo < base && base < hi);
            let levels = |modulated: bool| {
                let mut v = p.make_voice(48000, 3);
                v.note_on(57, 0.9, 0);
                let mut b = vec![0.0f32; 19200];
                v.render(&mut b[..9600]);
                let quieter = ParamValue::Num(base - 20.0);
                if modulated { v.set_mod_param("gainDb", &quieter) } else { v.set_param("gainDb", &quieter) }.unwrap();
                v.render(&mut b[9600..]);
                let rms = |x: &[f32]| (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt();
                20.0 * (rms(&b[14400..]) / rms(&b[4800..9600])).log10()
            };
            assert!((levels(true) + 20.0).abs() < 0.5, "{engine}: {} dB", levels(true));
            assert!(levels(false).abs() < 0.5, "{engine}: {} dB", levels(false));
        }
        assert!(!modulates_live("synth.fm"));
        assert_eq!(EngineParams::defaults("synth.fm").unwrap().get_num("nope"), None);
    }

    #[test]
    fn hats_choke() {
        let p = EngineParams::defaults("drum.analog808style").unwrap();
        let mut ch = p.make_voice(48000, 1);
        ch.note_on(42, 1.0, 0);
        assert!(ch.chokes_others() && ch.choke_group() == Some(1));
        let mut oh = p.make_voice(48000, 1);
        oh.note_on(46, 1.0, 0);
        assert!(!oh.chokes_others() && oh.choke_group() == Some(1));
    }
}
