use std::sync::OnceLock;

const MAX_DICE: usize = 12;
const MAX_SIDES: usize = 12;

/// Precomputed 4D lookup table for `win_probability(atk_dice, atk_sides, def_dice, def_sides)`.
/// Indexed by `[atk_dice][def_dice][atk_sides][def_sides]` for instant O(1) lookups inside MCTS.
static DICE_LUT: OnceLock<Vec<f64>> = OnceLock::new();

fn lut_index(atk_dice: usize, def_dice: usize, atk_sides: usize, def_sides: usize) -> usize {
    (((atk_dice * (MAX_DICE + 1) + def_dice) * (MAX_SIDES + 1) + atk_sides) * (MAX_SIDES + 1))
        + def_sides
}

fn init_lut() -> &'static [f64] {
    DICE_LUT.get_or_init(|| {
        let len = (MAX_DICE + 1) * (MAX_DICE + 1) * (MAX_SIDES + 1) * (MAX_SIDES + 1);
        let mut table = vec![0.0f64; len];
        for ad in 0..=MAX_DICE {
            for dd in 0..=MAX_DICE {
                for asd in 0..=MAX_SIDES {
                    for dsd in 0..=MAX_SIDES {
                        table[lut_index(ad, dd, asd, dsd)] =
                            compute_win_probability(ad as u32, asd as u32, dd as u32, dsd as u32);
                    }
                }
            }
        }
        table
    })
}

/// Exact analytical probability that `max(atk_dice d atk_sides) > max(def_dice d def_sides)`.
/// Uses an O(1) precomputed table for common dice bounds (`<= 12` dice, `<= 12` sides).
pub fn win_probability(atk_dice: u32, atk_sides: u32, def_dice: u32, def_sides: u32) -> f64 {
    let ad = atk_dice as usize;
    let dd = def_dice as usize;
    let asd = atk_sides as usize;
    let dsd = def_sides as usize;
    if ad <= MAX_DICE && dd <= MAX_DICE && asd <= MAX_SIDES && dsd <= MAX_SIDES {
        return init_lut()[lut_index(ad, dd, asd, dsd)];
    }
    compute_win_probability(atk_dice, atk_sides, def_dice, def_sides)
}

fn compute_win_probability(atk_dice: u32, atk_sides: u32, def_dice: u32, def_sides: u32) -> f64 {
    if atk_dice == 0 || atk_sides == 0 {
        return 0.0;
    }
    if def_dice == 0 || def_sides == 0 {
        return 1.0;
    }
    let atk_s = atk_sides as f64;
    let def_s = def_sides as f64;
    let mut prob = 0.0;
    let mut prev_cdf = 0.0;
    for face in 1..=atk_sides {
        let cdf = (face as f64 / atk_s).powi(atk_dice as i32);
        let p_face = cdf - prev_cdf;
        prev_cdf = cdf;
        if face <= 1 {
            continue;
        }
        let max_def_below = (face - 1).min(def_sides) as f64;
        let p_def_less = (max_def_below / def_s).powi(def_dice as i32);
        prob += p_face * p_def_less;
    }
    prob.clamp(0.0, 1.0)
}
