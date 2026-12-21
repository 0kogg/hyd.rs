/// Exact analytical probability that `max(atk_dice d atk_sides) > max(def_dice d def_sides)`.
///
/// Computed directly from CDF differences in `O(atk_sides)` with zero RNG noise.
pub fn win_probability(atk_dice: u32, atk_sides: u32, def_dice: u32, def_sides: u32) -> f64 {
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
