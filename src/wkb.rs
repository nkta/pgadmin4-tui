//! Décodage des géométries PostGIS (EWKB hexadécimal, sortie texte de `geometry` /
//! `geography`) en WKT lisible, pour la visionneuse de cellule (`v`).
//!
//! Types gérés : Point, LineString, Polygon, Multi*, GeometryCollection, avec
//! coordonnées Z / M (drapeaux EWKB ou codes ISO 1000/2000/3000) et SRID.

/// Géométrie décodée.
#[derive(Debug, Clone, PartialEq)]
pub struct Geometry {
    pub srid: Option<u32>,
    /// Nom du type (`POINT`, `POLYGON`, …) avec suffixe ` Z`, ` M` ou ` ZM`.
    pub kind: String,
    /// Représentation WKT (sans SRID).
    pub wkt: String,
    /// Nombre total de points.
    pub points: usize,
    /// Emprise (xmin, ymin, xmax, ymax) si au moins un point.
    pub bbox: Option<(f64, f64, f64, f64)>,
}

impl Geometry {
    /// Texte pour la visionneuse : en-tête puis WKT (EWKT si SRID).
    pub fn describe(&self) -> String {
        let mut out = format!("Type    : {}\n", self.kind);
        out.push_str(&format!(
            "SRID    : {}\n",
            self.srid.map_or("—".to_string(), |s| s.to_string())
        ));
        out.push_str(&format!("Points  : {}\n", self.points));
        if let Some((x1, y1, x2, y2)) = self.bbox {
            out.push_str(&format!("Emprise : {} {}, {} {}\n", num(x1), num(y1), num(x2), num(y2)));
        }
        out.push('\n');
        if let Some(srid) = self.srid {
            out.push_str(&format!("SRID={srid};"));
        }
        out.push_str(&self.wkt);
        out
    }
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    little: bool,
    points: usize,
    bbox: Option<(f64, f64, f64, f64)>,
}

fn num(v: f64) -> String {
    if v.is_finite() && v == v.trunc() && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let bytes = self.data.get(self.pos..self.pos + N)?;
        self.pos += N;
        bytes.try_into().ok()
    }

    fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|b| b[0])
    }

    fn u32(&mut self) -> Option<u32> {
        let b = self.take::<4>()?;
        Some(if self.little { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    }

    fn f64(&mut self) -> Option<f64> {
        let b = self.take::<8>()?;
        Some(if self.little { f64::from_le_bytes(b) } else { f64::from_be_bytes(b) })
    }

    fn count(&mut self) -> Option<usize> {
        let n = self.u32()? as usize;
        // Garde-fou : chaque élément occupe au moins 8 octets.
        (n <= self.data.len()).then_some(n)
    }

    fn point(&mut self, dims: usize) -> Option<String> {
        let mut coords = Vec::with_capacity(dims);
        for _ in 0..dims {
            coords.push(self.f64()?);
        }
        if coords.iter().all(|c| c.is_nan()) {
            return Some("EMPTY".into());
        }
        self.points += 1;
        let (x, y) = (coords[0], coords[1]);
        self.bbox = Some(match self.bbox {
            None => (x, y, x, y),
            Some((a, b, c, d)) => (a.min(x), b.min(y), c.max(x), d.max(y)),
        });
        Some(coords.iter().map(|&c| num(c)).collect::<Vec<_>>().join(" "))
    }

    fn points_list(&mut self, dims: usize) -> Option<String> {
        let n = self.count()?;
        if n == 0 {
            return Some("EMPTY".into());
        }
        let mut pts = Vec::with_capacity(n);
        for _ in 0..n {
            pts.push(self.point(dims)?);
        }
        Some(format!("({})", pts.join(", ")))
    }

    /// Lit une géométrie complète ; renvoie (type, corps WKT, srid).
    fn geometry(&mut self, depth: usize) -> Option<(String, String, Option<u32>)> {
        if depth > 32 {
            return None;
        }
        self.little = match self.u8()? {
            0 => false,
            1 => true,
            _ => return None,
        };
        let raw = self.u32()?;
        let mut has_z = raw & 0x8000_0000 != 0;
        let mut has_m = raw & 0x4000_0000 != 0;
        let srid = if raw & 0x2000_0000 != 0 { Some(self.u32()?) } else { None };
        let mut code = raw & 0x0FFF_FFFF;
        // Codes ISO : 1001 (Z), 2001 (M), 3001 (ZM).
        match code / 1000 {
            1 => has_z = true,
            2 => has_m = true,
            3 => {
                has_z = true;
                has_m = true;
            }
            0 => {}
            _ => return None,
        }
        code %= 1000;
        let dims = 2 + usize::from(has_z) + usize::from(has_m);
        let name = match code {
            1 => "POINT",
            2 => "LINESTRING",
            3 => "POLYGON",
            4 => "MULTIPOINT",
            5 => "MULTILINESTRING",
            6 => "MULTIPOLYGON",
            7 => "GEOMETRYCOLLECTION",
            _ => return None,
        };
        let suffix = match (has_z, has_m) {
            (true, true) => " ZM",
            (true, false) => " Z",
            (false, true) => " M",
            _ => "",
        };
        let body = match code {
            1 => {
                let p = self.point(dims)?;
                if p == "EMPTY" { p } else { format!("({p})") }
            }
            2 => self.points_list(dims)?,
            3 => {
                let n = self.count()?;
                if n == 0 {
                    "EMPTY".into()
                } else {
                    let mut rings = Vec::with_capacity(n);
                    for _ in 0..n {
                        rings.push(self.points_list(dims)?);
                    }
                    format!("({})", rings.join(", "))
                }
            }
            _ => {
                let n = self.count()?;
                if n == 0 {
                    "EMPTY".into()
                } else {
                    let mut parts = Vec::with_capacity(n);
                    for _ in 0..n {
                        let saved = self.little;
                        let (kind, body, _) = self.geometry(depth + 1)?;
                        self.little = saved;
                        parts.push(if code == 7 { format!("{kind} {body}") } else { body });
                    }
                    format!("({})", parts.join(", "))
                }
            }
        };
        Some((format!("{name}{suffix}"), body, srid))
    }
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

/// Décode une valeur hexadécimale EWKB (ex. `0101000020E6100000…`).
/// Renvoie `None` si la valeur n'en est pas une (ou si des octets restent en trop).
pub fn decode_hex_ewkb(raw: &str) -> Option<Geometry> {
    let s = raw.trim();
    // Une géométrie minimale (point vide) fait 21 octets ; on écarte les petits nombres hexadécimaux.
    if s.len() < 18 || !(s.starts_with("00") || s.starts_with("01")) {
        return None;
    }
    let data = hex_decode(s)?;
    let mut r = Reader { data: &data, pos: 0, little: true, points: 0, bbox: None };
    let (kind, body, srid) = r.geometry(0)?;
    if r.pos != data.len() {
        return None;
    }
    Some(Geometry { srid, wkt: format!("{kind} {body}"), kind, points: r.points, bbox: r.bbox })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn point_avec_srid() {
        // SELECT 'SRID=4326;POINT(2.35 48.85)'::geometry
        let g = decode_hex_ewkb("0101000020E6100000CDCCCCCCCCCC0240CDCCCCCCCC6C4840").unwrap();
        assert_eq!(g.srid, Some(4326));
        assert_eq!(g.wkt, "POINT (2.35 48.85)");
        assert!(g.describe().contains("SRID=4326;POINT (2.35 48.85)"));
    }

    #[test]
    fn polygone_et_collection() {
        // POLYGON((0 0,1 0,1 1,0 0)) sans SRID, little endian.
        let mut hex = String::from("01030000000100000004000000");
        for (x, y) in [(0.0f64, 0.0f64), (1.0, 0.0), (1.0, 1.0), (0.0, 0.0)] {
            for v in [x, y] {
                hex.push_str(
                    &v.to_le_bytes().iter().map(|b| format!("{b:02X}")).collect::<String>(),
                );
            }
        }
        let g = decode_hex_ewkb(&hex).unwrap();
        assert_eq!(g.wkt, "POLYGON ((0 0, 1 0, 1 1, 0 0))");
        assert_eq!(g.points, 4);
        assert_eq!(g.bbox, Some((0.0, 0.0, 1.0, 1.0)));

        // GEOMETRYCOLLECTION(POINT(1 2)) big endian, Z.
        let mut hex = String::from("000000000700000001");
        hex.push_str("0080000001");
        for v in [1.0f64, 2.0, 3.0] {
            hex.push_str(&v.to_be_bytes().iter().map(|b| format!("{b:02X}")).collect::<String>());
        }
        let g = decode_hex_ewkb(&hex).unwrap();
        assert_eq!(g.wkt, "GEOMETRYCOLLECTION (POINT Z (1 2 3))");
    }

    #[test]
    fn valeurs_qui_ne_sont_pas_des_geometries() {
        assert!(decode_hex_ewkb("deadbeef").is_none());
        assert!(decode_hex_ewkb("0123456789abcdef0123").is_none());
        assert!(decode_hex_ewkb("bonjour").is_none());
        // Octets en trop.
        assert!(decode_hex_ewkb("0101000020E6100000CDCCCCCCCCCC0240CDCCCCCCCC6C484000").is_none());
    }
}
