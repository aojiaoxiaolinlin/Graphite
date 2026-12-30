use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarkerHit<'a> {
	pub name: &'a str,
	/// Elapsed ticks on the host timeline, before wrapping.
	pub tick: u64,
}

impl Player {
	/// Enumerate root clip markers in (from, to]. Empty and reversed ranges yield no hits.
	/// At a loop seam the ending clip's last marker precedes the next clip's first.
	pub fn markers(&self, clip: &str, from: u64, to: u64, looping: bool) -> Result<impl Iterator<Item = MarkerHit<'_>>> {
		let id = lookup(&self.root().clip_ids, "clip", clip)?;
		let clip = &self.root_definition().clips[id];
		let duration = u64::from(clip.duration);
		let first = if looping { from / duration } else { 0 };
		let last = if looping { to / duration } else { 0 };
		let cycles = (from < to && !clip.markers.is_empty()).then_some(first..=last);
		Ok(cycles.into_iter().flatten().flat_map(move |cycle| {
			let base = cycle * duration;
			// Compare within the lap before adding the base, even on the final u64 lap.
			let start = clip.markers.partition_point(|m| from >= base && u64::from(m.time) <= from - base);
			let end = clip.markers.partition_point(|m| u64::from(m.time) <= to - base);
			clip.markers[start..end].iter().map(move |marker| MarkerHit {
				name: &marker.name,
				tick: base + u64::from(marker.time),
			})
		}))
	}
}
