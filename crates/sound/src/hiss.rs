//! A lit grenade's fuse, as short sizzles said over and over while it burns
//! ([`crate::Cue::Sizzle`]): the hiss is over within half a second of the
//! blast, or of a dud going out, because nothing longer was ever started.

/// Seconds between one sizzle and the next at one grenade: a take
/// (`assets/sound/freesound/fuse_short_*`, 0.46 s) less the 0.08 s of
/// equal-power fade at each end, and a frame to spare, so the joins hold the
/// level.
pub const BEAT_S: f32 = 0.36;
/// How many grenades hiss at once, the nearest ones: two voices each at a
/// join, which is all [`crate::MAX_SAME_CUE`] gives them.
pub const HISSING: usize = 3;
/// Later than this and the frame hitched: the beat starts over rather than
/// catching up.
const LATE_S: f32 = 0.05;
/// How far a grenade gets between two sizzles, metres: a lit one that turns
/// up this near where another was last heard is that one, come down.
const SAME_M: f32 = 6.0;

struct Row {
    id: u32,
    at: [f32; 3],
    /// Seconds until its next sizzle.
    next: f32,
}

/// Which grenades are hissing.
#[derive(Default)]
pub struct Hisses {
    rows: Vec<Row>,
}

impl Hisses {
    /// One frame: `start` a sizzle at each of the nearest of `lit` (id and
    /// place) that is due one. A grenade missing for a frame or two while the
    /// shard resends its loose stacks keeps its beat, and a start the mixer
    /// refused is asked for again on the next.
    pub fn tick(
        &mut self,
        dt: f32,
        ear: [f32; 3],
        lit: &mut [(u32, [f32; 3])],
        mut start: impl FnMut([f32; 3]),
    ) {
        for r in &mut self.rows {
            r.next -= dt;
        }
        lit.sort_by(|a, b| {
            let d = dist(a.1, ear).total_cmp(&dist(b.1, ear));
            d.then(a.0.cmp(&b.0))
        });
        for &(id, at) in lit.iter().take(HISSING) {
            let known = self.rows.iter().position(|r| r.id == id).or_else(|| {
                self.rows.iter().position(|r| {
                    dist(r.at, at) <= SAME_M && !lit.iter().any(|&(other, _)| other == r.id)
                })
            });
            let r = match known {
                Some(i) => &mut self.rows[i],
                None => {
                    let next = 0.0;
                    self.rows.push(Row { id, at, next });
                    self.rows.last_mut().expect("just pushed")
                }
            };
            (r.id, r.at) = (id, at);
            if r.next <= 0.0 {
                r.next = if r.next < -LATE_S { 0.0 } else { r.next } + BEAT_S;
                start(at);
            }
        }
        self.rows.retain(|r| r.next > 0.0);
    }
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}
