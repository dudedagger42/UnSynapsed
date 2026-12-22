//! Aether Strip extensions share one LED chain. Bends only affect the layout
//! on this computer. Never send a fabricated length to a controller.
use super::*;

pub const LIMIT: u8 = 240;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Layout([u8; 4]);

impl Layout {
    pub fn split(count: u8, bends: u8) -> Self {
        let mut out = Self::default();
        let mut left = count.min(LIMIT);
        let n = (bends.min(3) + 1).min(left);
        for i in 0..n {
            let size = left.div_ceil(n - i);
            out.0[i as usize] = size;
            left -= size;
        }
        out
    }
    pub fn lengths(&self) -> &[u8] {
        let n = self.0.iter().position(|&n| n == 0).unwrap_or(4);
        &self.0[..n]
    }
    pub fn configured(self) -> u16 {
        self.0.iter().copied().map(u16::from).sum()
    }
    pub fn for_count(self, count: u8) -> Self {
        let n = self.lengths().len();
        if n == 0
            || self.0[n..].iter().any(|&v| v != 0)
            || self.configured() > u16::from(count.min(LIMIT))
        {
            Self::split(count, 0)
        } else {
            self
        }
    }
    pub fn max_length(self, i: usize, count: u8) -> Option<u8> {
        let old = self.lengths().get(i)?;
        count
            .min(LIMIT)
            .checked_sub(u8::try_from(self.configured() - u16::from(*old)).ok()?)
    }
    pub fn set(&mut self, i: usize, count: u8, length: u8) -> bool {
        if length == 0 || self.max_length(i, count).is_none_or(|max| length > max) {
            return false;
        }
        self.0[i] = length;
        true
    }
    pub fn section(self, i: usize, count: u8) -> Option<std::ops::Range<u8>> {
        if self.for_count(count) != self {
            return None;
        }
        let &len = self.lengths().get(i)?;
        let start: u8 = self.0[..i].iter().sum();
        Some(start..start + len)
    }
    // Strip order is continuous. The second bend turns back across the
    // display and the third continues down the opposite side.
    pub(super) fn positions(self, count: u8) -> Vec<[u16; 2]> {
        let mut out = vec![];
        let mut pos = [0i32, 0];
        for (&len, [x, y]) in
            self.for_count(count)
                .lengths()
                .iter()
                .zip([[1, 0], [0, 1], [-1, 0], [0, -1]])
        {
            for _ in 0..len {
                pos[0] += x;
                pos[1] += y;
                out.push(pos);
            }
        }
        let left = out.iter().map(|p| p[0]).min().unwrap_or_default();
        let top = out.iter().map(|p| p[1]).min().unwrap_or_default();
        out.into_iter()
            .map(|[x, y]| [(x - left) as u16, (y - top) as u16])
            .collect()
    }
}

impl<T: std::io::Read + std::io::Write> Session<T> {
    pub(super) fn strip_length(&mut self) -> Result<u8> {
        let data = self.command(0x0f, 0x88, &[0, 0])?;
        let [1, _, count @ 1..=LIMIT, ..] = data.as_slice() else {
            anyhow::bail!("No usable LED chain was reported. Check the strip and its extensions.")
        };
        Ok(*count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remainder_goes_to_earliest_segments_and_bends_keep_led_order() {
        let mut s = Layout::split(50, 2);
        assert_eq!(s.lengths(), &[17, 17, 16]);
        assert_eq!(s.section(2, 50), Some(34..50));
        assert_eq!(s.max_length(1, 50), Some(17));
        assert!(!s.set(1, 50, 18));
        assert!(s.set(0, 50, 12));
        assert_eq!(s.max_length(1, 50), Some(22));
        assert_eq!(s.section(1, 50), Some(12..29));
        assert_eq!(s.for_count(44), Layout::split(44, 0));
        assert_eq!(s.for_count(96), s);
        assert_eq!(
            Layout::split(6, 2).positions(6),
            vec![[1, 0], [2, 0], [2, 1], [2, 2], [1, 2], [0, 2]]
        );
    }

    #[test]
    fn invalid_and_truncated_layouts_never_address_another_chain() {
        for data in [[0; 4], [0, 12, 0, 0], [10, 0, 3, 0], [240; 4]] {
            let bad = Layout(data);
            assert_eq!(bad.for_count(48), Layout::split(48, 0));
            assert_eq!(bad.section(0, 48), None);
        }
        for n in 1..=LIMIT {
            for bends in 0..=3 {
                let p = Layout::split(n, bends);
                assert_eq!(p.configured(), u16::from(n));
                assert!(p.section(p.lengths().len(), n).is_none());
                assert_eq!(p.positions(n).len(), usize::from(n));
            }
        }
    }
}
