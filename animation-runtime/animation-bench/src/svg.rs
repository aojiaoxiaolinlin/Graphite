use crate::skin::{ANGLES, Bones, PIN, Sleeve, outline};
use animation_player::DVec2;
use std::fmt::Write;

fn path_data(sample: impl Fn(usize, f64) -> DVec2) -> String {
	let mut path = String::from("M");
	for p in outline(144, sample) {
		write!(path, "{:.2},{:.2} ", p.x, p.y).unwrap();
	}
	path.push('Z');
	path
}

pub fn comparison(sleeves: &[Sleeve; 3]) -> String {
	let mut svg = String::from(
		r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="1120" height="1210" viewBox="0 0 1120 1210" font-family="DejaVu Sans, sans-serif" fill="#15283b">
<title>Two-bone sleeve deformation</title>
<rect width="1120" height="1210" fill="#fff"/>
<text x="36" y="50" font-weight="bold" font-size="28">Two-bone sleeve deformation</text>
<path d="M36 82h44" stroke="#15283b" stroke-width="2" stroke-dasharray="5 4"/>
<text x="91" y="87" font-size="16">Pointwise reference</text>
<circle cx="310" cy="81" r="5"/><text x="324" y="87" font-size="16">Reference pin</text>
<circle cx="495" cy="81" r="5" fill="white" stroke="#15283b" stroke-width="2"/><text x="509" y="87" font-size="16">Output pin</text>
<text x="1082" y="87" font-size="16" text-anchor="end">Maximum edge displacement and pin error in px</text>
<g font-size="18" text-anchor="middle" font-weight="bold">
<text x="260" y="138" fill="#b04421">Direct controls</text>
<text x="590" y="138" fill="#00766a">Joint subdivision</text>
<text x="920" y="138" fill="#5359b7">Skinned mesh</text>
</g>
"##,
	);
	for (row, angle) in ANGLES.into_iter().enumerate() {
		let y = 155 + row * 208;
		let bones = Bones::bent(angle);
		let reference = path_data(|side, t| bones.reference(side, t));
		let pin = bones.reference(0, PIN);
		writeln!(
			svg,
			r##"<g transform="translate(0 {y})">
<path d="M36 0H1084" stroke="#cdd6df"/>
<text x="36" y="44" font-size="21" font-weight="bold">{angle}°</text>
<defs><path id="ref{angle}" d="{reference}"/></defs>"##
		)
		.unwrap();
		for (column, sleeve) in sleeves.iter().enumerate() {
			let x = 260 + 330 * column;
			let color = ["#cf552b", "#008676", "#6369cd"][column];
			let mut output = sleeve.buffer();
			sleeve.skin(bones, &mut output);
			let errors = sleeve.errors(bones, &output);
			let shape = path_data(|side, t| sleeve.eval(&output, side, t));
			let mark = sleeve.eval(&output, 0, PIN);
			let offset = 96. * (f64::from(angle).to_radians().sin() / 2.);
			let center = 48. * (1. - f64::from(angle.min(90)).to_radians().cos());
			writeln!(
				svg,
				r#"<g transform="translate({x} 0)"><g transform="translate(0 89) scale(1.28) translate({center:.2} {:.2})">
<path d="{shape}" fill="{color}" fill-opacity="0.16" stroke="{color}" stroke-width="2.6"/>"#,
				-offset
			)
			.unwrap();
			for ([a, b, c], flipped) in sleeve.faces(&output) {
				let fill = if flipped { "#ed3544" } else { "none" };
				writeln!(
					svg,
					r#"<path d="M{:.1},{:.1} {:.1},{:.1} {:.1},{:.1}Z" fill="{fill}" stroke="{color}" stroke-width="0.4"/>"#,
					a.x, a.y, b.x, b.y, c.x, c.y
				)
				.unwrap();
			}
			let warning = if errors.flipped == 0 {
				String::new()
			} else {
				format!(r##"<tspan fill="#b04421"> · {} flipped</tspan>"##, errors.flipped)
			};
			writeln!(
				svg,
				r##"<use xlink:href="#ref{angle}" fill="none" stroke="#15283b" stroke-dasharray="3 2" stroke-width="1.3"/>
<circle cx="{:.2}" cy="{:.2}" r="4.3" fill="white" stroke="{color}" stroke-width="2"/>
<circle cx="{:.2}" cy="{:.2}" r="2.5"/>
</g><text y="192" text-anchor="middle" font-size="15">Max {:.3}   ·   Pin {:.3}{warning}</text></g>"##,
				mark.x,
				mark.y,
				pin.x,
				pin.y,
				errors.edge[0].max(errors.edge[1]),
				errors.pin
			)
			.unwrap();
		}
		writeln!(svg, "</g>").unwrap();
	}
	writeln!(svg, "</svg>").unwrap();
	svg
}
