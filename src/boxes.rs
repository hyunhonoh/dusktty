//! Box-drawing lines and block elements drawn as rectangles filling their cells, as
//! Ghostty and Windows Terminal draw them, instead of with the font: a font's glyphs
//! stop short of a line height taller than the font, which breaks a table's sides into
//! dashes, and a fallback font's don't line up. Work in device pixels so lines are
//! sharp and cells meet exactly.

/// How heavy a line from the middle of the cell to one edge is.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Arm {
    No,
    Light,
    Heavy,
    Double,
}

use Arm::{Double as D, Heavy as H, Light as L, No as N};

/// A rectangle in device pixels, and how much of the color it takes (shades).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub alpha: f32,
}

/// The lines of a character, toward the top, right, bottom and left. Rounded corners
/// are drawn square; diagonals are left to the font.
fn arms(c: char) -> Option<[Arm; 4]> {
    Some(match c {
        '─' => [N, L, N, L],
        '│' => [L, N, L, N],
        '┌' | '╭' => [N, L, L, N],
        '┐' | '╮' => [N, N, L, L],
        '└' | '╰' => [L, L, N, N],
        '┘' | '╯' => [L, N, N, L],
        '├' => [L, L, L, N],
        '┤' => [L, N, L, L],
        '┬' => [N, L, L, L],
        '┴' => [L, L, N, L],
        '┼' => [L, L, L, L],
        '╴' => [N, N, N, L],
        '╵' => [L, N, N, N],
        '╶' => [N, L, N, N],
        '╷' => [N, N, L, N],
        '━' => [N, H, N, H],
        '┃' => [H, N, H, N],
        '┏' => [N, H, H, N],
        '┓' => [N, N, H, H],
        '┗' => [H, H, N, N],
        '┛' => [H, N, N, H],
        '┣' => [H, H, H, N],
        '┫' => [H, N, H, H],
        '┳' => [N, H, H, H],
        '┻' => [H, H, N, H],
        '╋' => [H, H, H, H],
        '╸' => [N, N, N, H],
        '╹' => [H, N, N, N],
        '╺' => [N, H, N, N],
        '╻' => [N, N, H, N],
        '┍' => [N, H, L, N],
        '┎' => [N, L, H, N],
        '┑' => [N, N, L, H],
        '┒' => [N, N, H, L],
        '┕' => [L, H, N, N],
        '┖' => [H, L, N, N],
        '┙' => [L, N, N, H],
        '┚' => [H, N, N, L],
        '┝' => [L, H, L, N],
        '┞' => [H, L, L, N],
        '┟' => [L, L, H, N],
        '┠' => [H, L, H, N],
        '┡' => [H, H, L, N],
        '┢' => [L, H, H, N],
        '┥' => [L, N, L, H],
        '┦' => [H, N, L, L],
        '┧' => [L, N, H, L],
        '┨' => [H, N, H, L],
        '┩' => [H, N, L, H],
        '┪' => [L, N, H, H],
        '┭' => [N, L, L, H],
        '┮' => [N, H, L, L],
        '┯' => [N, H, L, H],
        '┰' => [N, L, H, L],
        '┱' => [N, L, H, H],
        '┲' => [N, H, H, L],
        '┵' => [L, L, N, H],
        '┶' => [L, H, N, L],
        '┷' => [L, H, N, H],
        '┸' => [H, L, N, L],
        '┹' => [H, L, N, H],
        '┺' => [H, H, N, L],
        '┽' => [L, L, L, H],
        '┾' => [L, H, L, L],
        '┿' => [L, H, L, H],
        '╀' => [H, L, L, L],
        '╁' => [L, L, H, L],
        '╂' => [H, L, H, L],
        '╃' => [H, L, L, H],
        '╄' => [H, H, L, L],
        '╅' => [L, L, H, H],
        '╆' => [L, H, H, L],
        '╇' => [H, H, L, H],
        '╈' => [L, H, H, H],
        '╉' => [H, L, H, H],
        '╊' => [H, H, H, L],
        '╼' => [N, H, N, L],
        '╽' => [L, N, H, N],
        '╾' => [N, L, N, H],
        '╿' => [H, N, L, N],
        '═' => [N, D, N, D],
        '║' => [D, N, D, N],
        '╔' => [N, D, D, N],
        '╗' => [N, N, D, D],
        '╚' => [D, D, N, N],
        '╝' => [D, N, N, D],
        '╠' => [D, D, D, N],
        '╣' => [D, N, D, D],
        '╦' => [N, D, D, D],
        '╩' => [D, D, N, D],
        '╬' => [D, D, D, D],
        '╒' => [N, D, L, N],
        '╓' => [N, L, D, N],
        '╕' => [N, N, L, D],
        '╖' => [N, N, D, L],
        '╘' => [L, D, N, N],
        '╙' => [D, L, N, N],
        '╛' => [L, N, N, D],
        '╜' => [D, N, N, L],
        '╞' => [L, D, L, N],
        '╟' => [D, L, D, N],
        '╡' => [L, N, L, D],
        '╢' => [D, N, D, L],
        '╤' => [N, D, L, D],
        '╥' => [N, L, D, L],
        '╧' => [L, D, N, D],
        '╨' => [D, L, N, L],
        '╪' => [L, D, L, D],
        '╫' => [D, L, D, L],
        _ => return None,
    })
}

/// Dashed lines: (horizontal, heavy, dashes in a cell).
fn dashes(c: char) -> Option<(bool, bool, u32)> {
    Some(match c {
        '╌' => (true, false, 2),
        '╍' => (true, true, 2),
        '┄' => (true, false, 3),
        '┅' => (true, true, 3),
        '┈' => (true, false, 4),
        '┉' => (true, true, 4),
        '╎' => (false, false, 2),
        '╏' => (false, true, 2),
        '┆' => (false, false, 3),
        '┇' => (false, true, 3),
        '┊' => (false, false, 4),
        '┋' => (false, true, 4),
        _ => return None,
    })
}

/// A part of a cell: (left, top, right, bottom) in eighths.
type Part = (u8, u8, u8, u8);

/// Block elements as parts of the cell, and the shades as a fraction of the color.
fn blocks(c: char) -> Option<(&'static [Part], f32)> {
    const FULL: &[Part] = &[(0, 0, 8, 8)];
    Some(match c {
        '█' => (FULL, 1.0),
        '░' => (FULL, 0.25),
        '▒' => (FULL, 0.5),
        '▓' => (FULL, 0.75),
        '▀' => (&[(0, 0, 8, 4)], 1.0),
        '▔' => (&[(0, 0, 8, 1)], 1.0),
        '▁' => (&[(0, 7, 8, 8)], 1.0),
        '▂' => (&[(0, 6, 8, 8)], 1.0),
        '▃' => (&[(0, 5, 8, 8)], 1.0),
        '▄' => (&[(0, 4, 8, 8)], 1.0),
        '▅' => (&[(0, 3, 8, 8)], 1.0),
        '▆' => (&[(0, 2, 8, 8)], 1.0),
        '▇' => (&[(0, 1, 8, 8)], 1.0),
        '▉' => (&[(0, 0, 7, 8)], 1.0),
        '▊' => (&[(0, 0, 6, 8)], 1.0),
        '▋' => (&[(0, 0, 5, 8)], 1.0),
        '▌' => (&[(0, 0, 4, 8)], 1.0),
        '▍' => (&[(0, 0, 3, 8)], 1.0),
        '▎' => (&[(0, 0, 2, 8)], 1.0),
        '▏' => (&[(0, 0, 1, 8)], 1.0),
        '▐' => (&[(4, 0, 8, 8)], 1.0),
        '▕' => (&[(7, 0, 8, 8)], 1.0),
        '▖' => (&[(0, 4, 4, 8)], 1.0),
        '▗' => (&[(4, 4, 8, 8)], 1.0),
        '▘' => (&[(0, 0, 4, 4)], 1.0),
        '▝' => (&[(4, 0, 8, 4)], 1.0),
        '▙' => (&[(0, 0, 4, 8), (4, 4, 8, 8)], 1.0),
        '▚' => (&[(0, 0, 4, 4), (4, 4, 8, 8)], 1.0),
        '▛' => (&[(0, 0, 8, 4), (0, 4, 4, 8)], 1.0),
        '▜' => (&[(0, 0, 8, 4), (4, 4, 8, 8)], 1.0),
        '▞' => (&[(4, 0, 8, 4), (0, 4, 4, 8)], 1.0),
        '▟' => (&[(4, 0, 8, 4), (0, 4, 8, 8)], 1.0),
        _ => return None,
    })
}

/// Whether `c` is drawn here rather than with the font.
pub fn drawn(c: char) -> bool {
    arms(c).is_some() || dashes(c).is_some() || blocks(c).is_some()
}

/// Whether a row of `c` looks the same drawn once across all its cells, so a run of
/// them is one rectangle (a table's top, a progress bar).
pub fn stretches(c: char) -> bool {
    matches!(arms(c), Some([N, a, N, b]) if a == b) || blocks(c).is_some_and(|(parts, _)| parts.iter().all(|p| p.0 == 0 && p.2 == 8))
}

/// The rectangles of `c` over the cells from `x0, y0` to `x1, y1` (device pixels,
/// whole numbers so neighbors meet), with `light` the thickness of a light line.
pub fn rects(c: char, x0: f32, y0: f32, x1: f32, y1: f32, light: f32) -> Vec<Rect> {
    let rect = |x0: f32, y0: f32, x1: f32, y1: f32| Rect { x0, y0, x1, y1, alpha: 1.0 };
    let (w, h) = (x1 - x0, y1 - y0);
    // Where a line `t` thick starts, to sit in the middle of the cell.
    let mid_x = |t: f32| x0 + ((w - t) / 2.0).floor();
    let mid_y = |t: f32| y0 + ((h - t) / 2.0).floor();
    let heavy = light * 2.0;
    if let Some((parts, alpha)) = blocks(c) {
        let at = |from: f32, size: f32, eighths: u8| from + (size * eighths as f32 / 8.0).round();
        return parts
            .iter()
            .map(|&(l, t, r, b)| Rect { x0: at(x0, w, l), y0: at(y0, h, t), x1: at(x0, w, r), y1: at(y0, h, b), alpha })
            .collect();
    }
    if let Some((across, thick, count)) = dashes(c) {
        let t = if thick { heavy } else { light };
        let (from, length) = if across { (x0, w) } else { (y0, h) };
        let step = length / count as f32;
        return (0..count)
            .map(|i| {
                let start = (from + step * i as f32 + step / 4.0).round();
                let end = (from + step * (i + 1) as f32 - step / 4.0).round().max(start + 1.0);
                if across { rect(start, mid_y(t), end, mid_y(t) + t) } else { rect(mid_x(t), start, mid_x(t) + t, end) }
            })
            .collect();
    }
    let Some([up, right, down, left]) = arms(c) else { return Vec::new() };
    if [up, right, down, left].contains(&L) && [up, right, down, left].contains(&D) {
        if left == D || right == D {
            return single_and_double(up != N, right != N, down != N, left != N, x0, y0, x1, y1, light);
        }
        // Turned: up and left, down and right trade places, as do x and y.
        return single_and_double(left != N, down != N, right != N, up != N, y0, x0, y1, x1, light)
            .into_iter()
            .map(|r| Rect { x0: r.y0, y0: r.x0, x1: r.y1, y1: r.x1, ..r })
            .collect();
    }
    if [up, right, down, left].contains(&D) {
        return double(up != N, right != N, down != N, left != N, x0, y0, x1, y1, light);
    }
    let thickness = |a: Arm| match a {
        N => 0.0,
        L => light,
        _ => heavy,
    };
    // Each arm reaches over the middle to the far side of the lines across it, so
    // corners and joins close.
    let across_v = thickness(up).max(thickness(down));
    let across_h = thickness(left).max(thickness(right));
    let mut out = Vec::new();
    if left != N {
        let (t, reach) = (thickness(left), across_v.max(thickness(left)));
        out.push(rect(x0, mid_y(t), mid_x(reach) + reach, mid_y(t) + t));
    }
    if right != N {
        let (t, reach) = (thickness(right), across_v.max(thickness(right)));
        out.push(rect(mid_x(reach), mid_y(t), x1, mid_y(t) + t));
    }
    if up != N {
        let (t, reach) = (thickness(up), across_h.max(thickness(up)));
        out.push(rect(mid_x(t), y0, mid_x(t) + t, mid_y(reach) + reach));
    }
    if down != N {
        let (t, reach) = (thickness(down), across_h.max(thickness(down)));
        out.push(rect(mid_x(t), mid_y(reach), mid_x(t) + t, y1));
    }
    out
}

/// Double lines: two light lines a light line apart, joined at corners and crossings
/// so the space between them runs through.
#[allow(clippy::too_many_arguments)]
fn double(up: bool, right: bool, down: bool, left: bool, x0: f32, y0: f32, x1: f32, y1: f32, t: f32) -> Vec<Rect> {
    let rect = |x0: f32, y0: f32, x1: f32, y1: f32| Rect { x0, y0, x1, y1, alpha: 1.0 };
    // The first (left, top) and second (right, bottom) of the two lines.
    let first_x = x0 + ((x1 - x0 - 3.0 * t) / 2.0).floor().max(0.0);
    let second_x = first_x + 2.0 * t;
    let first_y = y0 + ((y1 - y0 - 3.0 * t) / 2.0).floor().max(0.0);
    let second_y = first_y + 2.0 * t;
    let mut out = Vec::new();
    if right {
        let top = if up { second_x } else { first_x };
        let bottom = if down { second_x } else { first_x };
        out.push(rect(top, first_y, x1, first_y + t));
        out.push(rect(bottom, second_y, x1, second_y + t));
    }
    if left {
        let top = if up { first_x + t } else { second_x + t };
        let bottom = if down { first_x + t } else { second_x + t };
        out.push(rect(x0, first_y, top, first_y + t));
        out.push(rect(x0, second_y, bottom, second_y + t));
    }
    if down {
        let near = if left { second_y } else { first_y };
        let far = if right { second_y } else { first_y };
        out.push(rect(first_x, near, first_x + t, y1));
        out.push(rect(second_x, far, second_x + t, y1));
    }
    if up {
        let near = if left { first_y + t } else { second_y + t };
        let far = if right { first_y + t } else { second_y + t };
        out.push(rect(first_x, y0, first_x + t, near));
        out.push(rect(second_x, y0, second_x + t, far));
    }
    out
}

/// A single line up and down meeting a double one across: the double one reaches over
/// the single, which stops at the near double line through a tee and turns into the far
/// one at a corner.
#[allow(clippy::too_many_arguments)]
fn single_and_double(up: bool, right: bool, down: bool, left: bool, x0: f32, y0: f32, x1: f32, y1: f32, t: f32) -> Vec<Rect> {
    let rect = |x0: f32, y0: f32, x1: f32, y1: f32| Rect { x0, y0, x1, y1, alpha: 1.0 };
    let line = x0 + ((x1 - x0 - t) / 2.0).floor().max(0.0);
    let first = y0 + ((y1 - y0 - 3.0 * t) / 2.0).floor().max(0.0);
    let second = first + 2.0 * t;
    let (from, to) = match (left, right) {
        (true, true) => (x0, x1),
        (true, false) => (x0, line + t),
        _ => (line, x1),
    };
    let mut out = vec![rect(from, first, to, first + t), rect(from, second, to, second + t)];
    let tee = left && right;
    match (up, down) {
        (true, true) => out.push(rect(line, y0, line + t, y1)),
        (true, false) => out.push(rect(line, y0, line + t, if tee { first + t } else { second + t })),
        (false, true) => out.push(rect(line, if tee { second } else { first }, line + t, y1)),
        (false, false) => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws `c` into a grid of `w` × `h` device pixels, one character per pixel.
    fn draw(c: char, w: usize, h: usize, light: f32) -> Vec<String> {
        let mut grid = vec![vec!['.'; w]; h];
        for r in rects(c, 0.0, 0.0, w as f32, h as f32, light) {
            for row in grid.iter_mut().take(r.y1 as usize).skip(r.y0 as usize) {
                for pixel in row.iter_mut().take(r.x1 as usize).skip(r.x0 as usize) {
                    *pixel = '#';
                }
            }
        }
        grid.into_iter().map(|row| row.into_iter().collect()).collect()
    }

    #[test]
    fn lines_reach_the_edges_so_cells_join() {
        assert_eq!(draw('│', 5, 4, 1.0), ["..#..", "..#..", "..#..", "..#.."]);
        assert_eq!(draw('─', 5, 5, 1.0), [".....", ".....", "#####", ".....", "....."]);
        assert_eq!(draw('┌', 5, 5, 1.0), [".....", ".....", "..###", "..#..", "..#.."]);
        assert_eq!(draw('┼', 5, 5, 1.0), ["..#..", "..#..", "#####", "..#..", "..#.."]);
        assert_eq!(draw('┏', 6, 6, 1.0), ["......", "......", "..####", "..####", "..##..", "..##.."]);
    }

    #[test]
    fn double_lines_keep_their_gap_through_corners() {
        assert_eq!(
            draw('╔', 7, 7, 1.0),
            [".......", ".......", "..#####", "..#....", "..#.###", "..#.#..", "..#.#.."]
        );
        assert_eq!(
            draw('╬', 7, 7, 1.0),
            ["..#.#..", "..#.#..", "###.###", ".......", "###.###", "..#.#..", "..#.#.."]
        );
        assert_eq!(draw('═', 4, 5, 1.0), ["....", "####", "....", "####", "...."]);
    }

    #[test]
    fn mixed_lines_join() {
        assert_eq!(draw('┡', 6, 6, 1.0), ["..##..", "..##..", "..####", "..####", "..#...", "..#..."]);
        assert_eq!(draw('╤', 7, 7, 1.0), [".......", ".......", "#######", ".......", "#######", "...#...", "...#..."]);
        assert_eq!(draw('╒', 7, 7, 1.0), [".......", ".......", "...####", "...#...", "...####", "...#...", "...#..."]);
        assert_eq!(draw('╪', 7, 7, 1.0), ["...#...", "...#...", "#######", "...#...", "#######", "...#...", "...#..."]);
        assert_eq!(draw('╟', 7, 7, 1.0), ["..#.#..", "..#.#..", "..#.#..", "..#.###", "..#.#..", "..#.#..", "..#.#.."]);
        assert_eq!(draw('╥', 7, 7, 1.0), [".......", ".......", ".......", "#######", "..#.#..", "..#.#..", "..#.#.."]);
    }

    #[test]
    fn blocks_and_shades() {
        assert_eq!(draw('▄', 2, 4, 1.0), ["..", "..", "##", "##"]);
        assert_eq!(draw('▐', 4, 1, 1.0), ["..##"]);
        assert_eq!(rects('▒', 0.0, 0.0, 8.0, 16.0, 1.0)[0].alpha, 0.5);
        assert!(stretches('─') && stretches('█') && stretches('▄') && !stretches('▌') && !stretches('┼') && !stretches('┄'));
        assert!(drawn('╭') && !drawn('a') && !drawn('╱'));
    }

    #[test]
    fn dashes_leave_gaps() {
        assert_eq!(draw('╌', 8, 3, 1.0), ["........", ".##..##.", "........"]);
    }
}
