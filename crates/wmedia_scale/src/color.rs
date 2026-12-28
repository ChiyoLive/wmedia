use super::{ColorTags, Error, Image, Matrix};

fn rgb(tags: ColorTags) -> Result<(), Error> {
    if !tags.full_range || !matches!(tags.matrix, 0 | 2) {
        return Err(Error::Color(tags));
    }
    Ok(())
}

fn preserve(src: u8, requested: u8) -> Result<u8, Error> {
    match (src, requested) {
        (a, 2) => Ok(a),
        (2, b) => Ok(b),
        (a, b) if a == b => Ok(a),
        _ => Err(Error::ColorChange),
    }
}

fn transform(tags: Option<ColorTags>) -> Result<Matrix, Error> {
    let t = tags.filter(|c| c.matrix != 2).ok_or(Error::MissingColor)?;
    Matrix::new(t.matrix, t.full_range).ok_or(Error::Color(t))
}

pub(super) fn resolve(src: Image, dst: &mut Image) -> Result<Option<Matrix>, Error> {
    if src.rgb()
        && let Some(t) = src.color
    {
        rgb(t)?;
    }
    if dst.rgb()
        && let Some(t) = dst.color
    {
        rgb(t)?;
    }
    if src.rgb() == dst.rgb() {
        if dst.color.is_some() && dst.color != src.color {
            return Err(Error::ColorChange);
        }
        dst.color = src.color;
        return Ok(None);
    }
    let matrix = transform(if src.rgb() { dst.color } else { src.color })?;
    let unspecified = ColorTags {
        primaries: 2,
        transfer: 2,
        matrix: 0,
        full_range: true,
    };
    let from = src.color.unwrap_or(unspecified);
    let mut out = dst.color.unwrap_or(unspecified);
    if dst.rgb() {
        out.matrix = 0;
        out.full_range = true;
    }
    out.primaries = preserve(from.primaries, out.primaries)?;
    out.transfer = preserve(from.transfer, out.transfer)?;
    dst.color = Some(out);
    Ok(Some(matrix))
}

pub(super) fn matches(expected: Option<ColorTags>, actual: Option<ColorTags>) -> bool {
    let Some(actual) = actual else { return true };
    let Some(expected) = expected else {
        return false;
    };
    let fits = |a, b| a == 2 || a == b;
    fits(actual.matrix, expected.matrix)
        && fits(actual.primaries, expected.primaries)
        && fits(actual.transfer, expected.transfer)
        && actual.full_range == expected.full_range
}
