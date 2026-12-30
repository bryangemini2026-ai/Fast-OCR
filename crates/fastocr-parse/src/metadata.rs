//! Exclude individual annotation cells, never a whole drawing strip.
use super::{ExclusionZone, TextRegionBox};

fn center((_, (x, y, r, b)): &TextRegionBox<'_>) -> (f32, f32) {
    ((x + r) * 0.5, (y + b) * 0.5)
}
fn zone(zones: &mut Vec<ExclusionZone>, b: &TextRegionBox<'_>) {
    let (x, y) = center(b);
    // Restrict the exclusion to this OCR center; a nearby dimension can overlap the box.
    zones.push(ExclusionZone {
        x0: x - 0.5,
        x1: x + 0.5,
        y0: y - 0.5,
        y1: y + 0.5,
    });
}
fn integer(t: &str) -> bool {
    (1..=3).contains(&t.len()) && t.bytes().all(|c| c.is_ascii_digit())
}
fn header(t: Option<&str>, names: &[&str]) -> bool {
    t.is_some_and(|t| names.iter().any(|n| t.trim().eq_ignore_ascii_case(n)))
}
pub(super) fn metadata_zones(rows: &[TextRegionBox<'_>], zones: &mut Vec<ExclusionZone>) {
    for row in rows {
        let Some(t) = row.0.map(str::trim) else {
            continue;
        };
        let (x, y) = center(row);
        let (_, top, right, bottom) = row.1;
        let h = bottom - top;
        if h < 4.0 {
            continue;
        }
        let tag = t
            .strip_prefix('(')
            .and_then(|v| v.strip_suffix(')'))
            .is_some_and(|n| n.starts_with('0') && integer(n))
            || t.split_once('-').is_some_and(|(a, b)| {
                integer(a) && b.len() == 1 && b.as_bytes()[0].is_ascii_uppercase()
            });
        if tag
            && rows.iter().any(|other| {
                let (l, _, _, _) = other.1;
                l >= right - h * 0.2
                    && l < right + h * 2.0
                    && (center(other).1 - y).abs() < h * 0.5
                    && other.0.is_some_and(|s| {
                        s.chars().filter(|c| ('가'..='힣').contains(c)).count() >= 3
                            && !s.contains(['±', 'Ø', '⌀'])
                    })
            })
        {
            zone(zones, row);
        }
        // Require a paired units column and its value on the same row.
        if header(Some(t), &["개정", "rev", "rev.", "revision"]) {
            let value = rows
                .iter()
                .filter(|o| {
                    let (a, b) = center(o);
                    (x - a).abs() < h * 0.6 && (h..3.5 * h).contains(&(b - y))
                })
                .min_by(|a, b| center(a).1.total_cmp(&center(b).1));
            if let Some(v) = value
                && v.0.is_some_and(integer)
                && rows.iter().any(|u| {
                    let (a, b) = center(u);
                    let span = (a - x).abs();
                    let scale_between = || {
                        rows.iter().any(|s| {
                            let (sx, sy) = center(s);
                            header(s.0, &["척도", "scale"])
                                && (sy - y).abs() < h
                                && (sx - (x + a) * 0.5).abs() < span * 0.25
                        })
                    };
                    header(u.0, &["단위", "unit", "units"])
                        && (b - y).abs() < h * 0.7
                        && ((2. * h..14. * h).contains(&span)
                            || (14. * h..26. * h).contains(&span) && scale_between())
                        && rows.iter().any(|m| {
                            header(m.0, &["mm", "cm", "inch", "in"])
                                && (center(m).0 - a).abs() < h
                                && (center(m).1 - center(v).1).abs() < h * 0.7
                        })
                })
            {
                zone(zones, v);
            }
        }
        if header(Some(t), &["척도", "scale"]) {
            // Projection caption above adjacent unit and scale headers (e.g. 제3각).
            if rows.iter().any(|o| {
                header(o.0, &["단위", "unit", "units"])
                    && (center(o).1 - y).abs() < h
                    && (x - center(o).0).abs() < h * 7.0
            }) {
                for o in rows {
                    let (a, b) = center(o);
                    let (l, u, r, d) = o.1;
                    if matches!(o.0, Some("1" | "3"))
                        && (x - a).abs() < h
                        && (h * 1.5..h * 4.5).contains(&(y - b))
                        && r - l > 1.6 * (d - u)
                    {
                        zone(zones, o);
                    }
                }
            }
        }
        if !header(Some(t), &["번호", "품번", "no.", "item"]) {
            continue;
        }
        // Require a consistent four-column parts list. Stop at the first broken row.
        let column = |keys: &[&str]| {
            rows.iter()
                .filter(|o| {
                    let (a, b) = center(o);
                    a > x && a - x < 32.0 * h && (b - y).abs() < h && header(o.0, keys)
                })
                .map(|o| center(o).0)
                .min_by(f32::total_cmp)
        };
        let (Some(name), Some(material), Some(qty)) = (
            column(&["품명", "명칭", "description", "name"]),
            column(&["재질", "material"]),
            column(&["수량", "qty", "qty."]),
        ) else {
            continue;
        };
        if !(name < material && material < qty) {
            continue;
        }
        let mut ids: Vec<_> = rows
            .iter()
            .filter(|o| (center(o).0 - x).abs() < h && center(o).1 > y && o.0.is_some_and(integer))
            .collect();
        ids.sort_by(|a, b| center(a).1.total_cmp(&center(b).1));
        let mut last = y;
        for id in ids {
            let cy = center(id).1;
            if !(0.65 * h..2.6 * h).contains(&(cy - last)) {
                break;
            }
            let cell = |cx: f32| {
                rows.iter()
                    .find(|o| {
                        let (a, b) = center(o);
                        (a - cx).abs() < h && (b - cy).abs() < h * 0.65
                    })
                    .and_then(|o| o.0.map(|s| (o, s)))
            };
            let (Some((_, part)), Some((_, mat)), Some((count, n))) =
                (cell(name), cell(material), cell(qty))
            else {
                break;
            };
            if !part.chars().any(char::is_alphabetic)
                || !mat.chars().any(char::is_alphabetic)
                || !integer(n)
            {
                break;
            }
            zone(zones, id);
            zone(zones, count);
            last = cy;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wide_revision_table_requires_an_intervening_scale_header() {
        let rows = [
            (Some("Rev"), (0., 0., 40., 20.)),
            (Some("42"), (4., 55., 36., 75.)),
            (Some("UNIT"), (350., 0., 410., 20.)),
            (Some("mm"), (360., 55., 400., 75.)),
            (Some("SCALE"), (175., 0., 225., 20.)),
        ];
        let mut z = vec![];
        metadata_zones(&rows[..4], &mut z);
        assert!(z.is_empty());
        metadata_zones(&rows, &mut z);
        assert_eq!(z.len(), 1);
        assert!(z[0].contains_center(20., 65.));
    }
    #[test]
    fn revision_needs_units_column_and_only_excludes_one_value() {
        let rows = [
            (Some("REV."), (100., 0., 140., 20.)),
            (Some("17"), (110., 40., 130., 60.)),
            (Some("17"), (110., 56., 130., 76.)),
            (Some("단위"), (0., 0., 40., 20.)),
            (Some("mm"), (0., 41., 40., 61.)),
        ];
        let mut z = vec![];
        metadata_zones(&rows[..4], &mut z);
        assert!(z.is_empty());
        metadata_zones(&rows, &mut z);
        assert_eq!(z.len(), 1);
        assert!(z[0].contains_center(120., 50.));
    }
    #[test]
    fn only_identifiers_with_context_are_filtered() {
        let data = [
            (Some("(01)"), (0., 0., 20., 20.)),
            (Some("구동부"), (35., 0., 120., 20.)),
            (Some("(01)"), (0., 100., 20., 120.)),
            (Some("12-A"), (0., 150., 40., 170.)),
            (Some("Ø30"), (50., 150., 120., 170.)),
        ];
        let mut z = vec![];
        metadata_zones(&data, &mut z);
        assert_eq!(z.len(), 1);
        assert!(z[0].contains_center(10., 10.));
    }
    #[test]
    fn parts_list_ends_at_missing_material() {
        let rows = [
            (Some("번호"), (0., 0., 20., 20.)),
            (Some("품명"), (60., 0., 80., 20.)),
            (Some("재질"), (120., 0., 140., 20.)),
            (Some("수량"), (180., 0., 200., 20.)),
            (Some("02"), (0., 30., 20., 50.)),
            (Some("부시"), (60., 30., 80., 50.)),
            (Some("S45C"), (120., 30., 140., 50.)),
            (Some("2"), (180., 30., 200., 50.)),
            (Some("35"), (0., 60., 20., 80.)),
        ];
        let mut z = vec![];
        metadata_zones(&rows, &mut z);
        assert_eq!(z.len(), 2);
        assert!(!z.iter().any(|z| z.contains_center(10., 70.)));
    }
}
