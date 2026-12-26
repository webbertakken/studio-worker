//! The five meters in the status bar: CPU, RAM, GPU, VRAM and DISK of this computer, as Spinner
//! has them in its footer.  Rule: docs/runtime/daemon-and-tray.md, "Meters".

pub mod machine;
pub mod watch;

use eframe::egui::{self, pos2, vec2, Align2, FontId, Rect, Sense};

use super::format::{format_bytes, format_bytes_pair};
use super::theme::{Palette, Tone};
use machine::{Fill, Readings};

/// Dots in a gauge: one for each 5%.
const DOTS: usize = 20;
/// Width of one meter and the gap to the next, in points.
const WIDTH: f32 = 92.0;
const GAP: f32 = 16.0;
/// Width of all five.
pub const STRIP_WIDTH: f32 = 5.0 * WIDTH + 4.0 * GAP;
/// Height of a meter's words and its dots together, in points.
const HEIGHT: f32 = 18.0;
const DOT: f32 = 3.0;

/// The share from which something that fills up is amber, and red.
const AMBER_FROM: f32 = 0.60;
const RED_FROM: f32 = 0.85;
const GIB: u64 = 1024 * 1024 * 1024;
const HOME_DISK: &str = "The disk with your home folder";
/// The free space under which the disk is amber, and red.  Not its share: a large disk that is
/// 90% full may have plenty left.  Safe ranges 20..=500 and 10..=200 GiB.
const DISK_AMBER_UNDER: u64 = 100 * GIB;
const DISK_RED_UNDER: u64 = 50 * GIB;

/// One meter, ready to draw.
#[derive(Debug, Clone, PartialEq)]
pub struct Meter {
    pub label: &'static str,
    pub value: String,
    /// 0..=1; `None` when it is not known.
    pub fraction: Option<f32>,
    pub tone: Tone,
    /// The whole story, on hover.
    pub hint: String,
}

/// The five, from the latest readings.
pub fn meters(readings: Option<&Readings>) -> [Meter; 5] {
    let gpu = readings.and_then(|r| r.gpu.as_ref());
    let unknown = |why: &'static str| match readings {
        Some(_) => why,
        None => "measuring\u{2026}",
    };
    let (unread, no_card) = (
        unknown("could not be read"),
        unknown("no NVIDIA card answers"),
    );
    let cpu = readings.and_then(|r| Some((r.cpu?, r.threads)));
    let memory = readings.and_then(|r| r.memory);
    let disk = readings.and_then(|r| r.disk);
    [
        match cpu {
            Some((busy, threads)) => Meter {
                hint: format!("Processor: {} busy, {threads} threads", percent(busy)),
                ..Meter::of("CPU", percent(busy), busy)
            },
            None => Meter::unknown("CPU", "Processor", unread),
        },
        match memory {
            Some(fill) => Meter {
                hint: format!("Memory: {}", story(fill)),
                ..Meter::of("RAM", pair(fill), fill.fraction())
            },
            None => Meter::unknown("RAM", "Memory", unread),
        },
        match gpu {
            Some(card) => Meter {
                hint: format!("{}: {} busy", card.name, percent(card.busy)),
                ..Meter::of("GPU", percent(card.busy), card.busy)
            },
            None => Meter::unknown("GPU", "Graphics card", no_card),
        },
        match gpu.map(|card| card.memory) {
            Some(fill) => Meter {
                hint: format!("Graphics memory, of every program: {}", story(fill)),
                ..Meter::of("VRAM", pair(fill), fill.fraction())
            },
            None => Meter::unknown("VRAM", "Graphics memory", no_card),
        },
        match disk {
            Some(fill) => Meter {
                tone: disk_tone(fill.free),
                hint: format!("{HOME_DISK}: {}", story(fill)),
                ..Meter::of("DISK", percent(fill.fraction()), fill.fraction())
            },
            None => Meter::unknown("DISK", HOME_DISK, unread),
        },
    ]
}

impl Meter {
    fn of(label: &'static str, value: String, fraction: f32) -> Self {
        Self {
            label,
            value,
            fraction: Some(fraction),
            tone: match fraction {
                f if f >= RED_FROM => Tone::Bad,
                f if f >= AMBER_FROM => Tone::Busy,
                _ => Tone::Good,
            },
            hint: String::new(),
        }
    }

    fn unknown(label: &'static str, what: &str, why: &str) -> Self {
        Self {
            label,
            value: "\u{2014}".into(),
            fraction: None,
            tone: Tone::Neutral,
            hint: format!("{what}: {why}"),
        }
    }
}

fn disk_tone(free: u64) -> Tone {
    match free {
        free if free < DISK_RED_UNDER => Tone::Bad,
        free if free < DISK_AMBER_UNDER => Tone::Busy,
        _ => Tone::Good,
    }
}

fn percent(fraction: f32) -> String {
    format!("{:.0}%", fraction * 100.0)
}

fn pair(fill: Fill) -> String {
    format_bytes_pair(fill.used, fill.total())
}

fn story(fill: Fill) -> String {
    let [used, total, free] = [fill.used, fill.total(), fill.free].map(format_bytes);
    format!("{used} used of {total}, {free} free")
}

/// How many of [`DOTS`] are lit.
fn lit(fraction: f32) -> usize {
    (fraction.clamp(0.0, 1.0) * DOTS as f32).round() as usize
}

/// Draw the five side by side.
pub fn strip(ui: &mut egui::Ui, meters: &[Meter; 5]) {
    let (all, _) = ui.allocate_exact_size(vec2(STRIP_WIDTH, HEIGHT), Sense::hover());
    let mut left = all.left();
    for meter in meters {
        let rect = Rect::from_min_size(pos2(left, all.top()), vec2(WIDTH, HEIGHT));
        left += WIDTH + GAP;
        let response = ui.interact(rect, ui.scope_id().with(meter.label), Sense::hover());
        response.widget_info(|| {
            let said = format!("{} {}", meter.label, meter.value);
            egui::WidgetInfo::labeled(egui::Role::Label, true, said)
        });
        paint(ui, rect, meter);
        response.on_hover_text(&meter.hint);
    }
}

/// `LABEL value` over the dots.
fn paint(ui: &egui::Ui, rect: Rect, meter: &Meter) {
    let p = *Palette::of_ui(ui);
    let painter = ui.painter();
    let colour = p.tone(meter.tone);
    let words = rect.bottom() - DOT - 2.0;
    let word = |at, align, text: &str, size, colour| {
        painter.text(at, align, text, FontId::proportional(size), colour);
    };
    let (label, value) = (pos2(rect.left(), words), pos2(rect.right(), words));
    word(label, Align2::LEFT_BOTTOM, meter.label, 10.0, p.muted);
    word(value, Align2::RIGHT_BOTTOM, &meter.value, 11.0, colour);

    let lit = meter.fraction.map_or(0, lit);
    let step = (rect.width() - DOT) / (DOTS - 1) as f32;
    for i in 0..DOTS {
        let centre = rect.left_bottom() + vec2(DOT / 2.0 + i as f32 * step, -DOT / 2.0);
        let fill = if i < lit { colour } else { p.neutral_soft };
        painter.circle_filled(centre, DOT / 2.0, fill);
    }
}

#[cfg(test)]
mod tests {
    use super::machine::Gpu;
    use super::*;

    fn gib(n: f64) -> u64 {
        (n * GIB as f64) as u64
    }

    fn fill(used: f64, free: f64) -> Fill {
        Fill {
            used: gib(used),
            free: gib(free),
        }
    }

    fn readings() -> Readings {
        Readings {
            cpu: Some(0.912),
            threads: 16,
            memory: Some(fill(41.0, 23.0)),
            gpu: Some(Gpu {
                name: "NVIDIA GeForce RTX 2080 Ti".into(),
                busy: 0.38,
                memory: fill(6.2, 4.8),
            }),
            disk: Some(fill(720.0, 265.0)),
        }
    }

    #[test]
    fn each_meter_says_its_value_its_share_and_the_whole_story() {
        let shown = meters(Some(&readings()));
        let told = shown
            .each_ref()
            .map(|m| (m.label, m.value.as_str(), m.tone, m.hint.as_str()));
        assert_eq!(
            told,
            [
                ("CPU", "91%", Tone::Bad, "Processor: 91% busy, 16 threads"),
                (
                    "RAM",
                    "41/64G",
                    Tone::Busy,
                    "Memory: 41G used of 64G, 23G free"
                ),
                (
                    "GPU",
                    "38%",
                    Tone::Good,
                    "NVIDIA GeForce RTX 2080 Ti: 38% busy"
                ),
                (
                    "VRAM",
                    "6.2/11G",
                    Tone::Good,
                    "Graphics memory, of every program: 6.2G used of 11G, 4.8G free"
                ),
                (
                    "DISK",
                    "73%",
                    Tone::Good,
                    "The disk with your home folder: 720G used of 985G, 265G free"
                ),
            ]
        );
        assert_eq!(shown[1].fraction, Some(41.0 / 64.0));
    }

    #[test]
    fn what_is_not_known_shows_a_dash_and_says_why() {
        for meter in meters(None) {
            assert_eq!((meter.value.as_str(), meter.fraction), ("\u{2014}", None));
            assert!(meter.hint.ends_with("measuring\u{2026}"), "{}", meter.hint);
        }
        let hints = meters(Some(&Readings::default())).map(|m| m.hint);
        assert_eq!(
            hints,
            [
                "Processor: could not be read",
                "Memory: could not be read",
                "Graphics card: no NVIDIA card answers",
                "Graphics memory: no NVIDIA card answers",
                "The disk with your home folder: could not be read",
            ]
        );
    }

    #[test]
    fn a_share_is_amber_from_60_percent_and_red_from_85() {
        let tone = |busy| {
            let readings = Readings {
                cpu: Some(busy),
                ..Readings::default()
            };
            meters(Some(&readings))[0].tone
        };
        assert_eq!(
            [0.0, 0.59, 0.60, 0.84, 0.85, 1.0].map(tone),
            [
                Tone::Good,
                Tone::Good,
                Tone::Busy,
                Tone::Busy,
                Tone::Bad,
                Tone::Bad
            ]
        );
    }

    #[test]
    fn the_disk_takes_its_colour_from_the_space_that_is_left() {
        let tone = |free| {
            let readings = Readings {
                disk: Some(fill(3_000.0, free)),
                ..Readings::default()
            };
            meters(Some(&readings))[4].tone
        };
        assert_eq!(
            [300.0, 100.0, 99.0, 50.0, 49.0].map(tone),
            [Tone::Good, Tone::Good, Tone::Busy, Tone::Busy, Tone::Bad]
        );
    }

    #[test]
    fn a_dot_lights_for_each_five_percent() {
        assert_eq!(
            [0.0, 0.02, 0.03, 0.5, 0.99, 1.0, 7.0].map(lit),
            [0, 0, 1, 10, 20, 20, 20]
        );
    }

    #[test]
    fn the_strip_is_drawn_and_read_aloud() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let shown = meters(Some(&readings()));
        let mut width = 0.0;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.horizontal(|ui| {
                strip(ui, &shown);
                width = ui.min_rect().width();
            });
        });
        out.textures_delta.clear();
        assert_eq!(width, STRIP_WIDTH);
        let tree = format!("{:?}", out.platform_output.accesskit_update);
        for meter in &shown {
            let said = format!("{} {}", meter.label, meter.value);
            assert!(tree.contains(&said), "{said} in {tree}");
        }
    }
}
