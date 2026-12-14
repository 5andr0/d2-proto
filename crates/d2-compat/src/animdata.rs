//! The animation data file: 256 buckets, each a record count and that many 160-byte records
//! (an 8-byte name, the frame count, the speed and the frame flags).

use crate::fit::Profile;
use crate::report::{Finding, Refusal, Report};
use crate::rules::Rules;

const BUCKETS: usize = 256;
const RECORD: usize = 160;
const NAME: usize = 8;
const SPEED: usize = 12;

/// Give the records [`Rules::animations`] names their speed, and with `profile.balance_114`
/// (any group) those of [`crate::BalanceRules::animations`]. With `profile.legacy_content` the
/// records of [`crate::LegacyRules::animations`] and the second record of each
/// [`crate::LegacyRules::repeated_animations`] name are dropped. A named record the file lacks,
/// or a file that ends inside a bucket, refuses it.
pub fn fit_animdata(
    bytes: &mut Vec<u8>,
    rules: &Rules,
    profile: Profile,
    report: &mut Report,
) -> Result<(), Refusal> {
    let buckets = buckets(bytes)?;
    let name_of = |bytes: &[u8], record: usize| {
        let name = &bytes[record..record + NAME];
        name[..name.iter().position(|&byte| byte == 0).unwrap_or(NAME)].to_vec()
    };
    let records: Vec<usize> = buckets.iter().flatten().copied().collect();
    let named = |bytes: &[u8], name: &str| -> Vec<usize> {
        records
            .iter()
            .copied()
            .filter(|&record| name_of(bytes, record).eq_ignore_ascii_case(name.as_bytes()))
            .collect()
    };
    let mut missing = Vec::new();
    let balance: &[_] = match profile.balance_114.any() {
        true => rules.balance.animations,
        false => &[],
    };
    for animation in rules.animations.iter().chain(balance) {
        let matching = named(bytes, animation.name);
        if matching.is_empty() {
            missing.push(format!("animdata: no record {:?}", animation.name));
        }
        for record in matching {
            let field = record + SPEED..record + SPEED + 4;
            let later = u32::from_le_bytes(bytes[field.clone()].try_into().expect("four bytes"));
            if later != animation.speed {
                bytes[field].copy_from_slice(&animation.speed.to_le_bytes());
                report.note(
                    Finding::ClassicAnimation,
                    "animdata",
                    animation.name,
                    "speed",
                    format!("{later} -> {}", animation.speed),
                );
            }
        }
    }
    let mut dropped = Vec::new();
    if profile.legacy_content {
        for name in rules.legacy.animations {
            let matching = named(bytes, name);
            if matching.is_empty() {
                missing.push(format!("animdata: no record {name:?}"));
            }
            dropped.extend(matching.into_iter().map(|record| (record, *name, "")));
        }
        for name in rules.legacy.repeated_animations {
            let matching = named(bytes, name);
            if matching.len() < 2 {
                missing.push(format!("animdata: no second record {name:?}"));
            }
            dropped.extend(
                matching
                    .into_iter()
                    .skip(1)
                    .map(|record| (record, *name, "second record")),
            );
        }
    }
    if !missing.is_empty() {
        return Err(Refusal::MissingKeys(missing));
    }
    if dropped.is_empty() {
        return Ok(());
    }
    for (_, name, detail) in &dropped {
        report.note(Finding::NewContentRow, "animdata", *name, "", *detail);
    }
    let dropped: Vec<usize> = dropped.into_iter().map(|(record, _, _)| record).collect();
    let mut kept = Vec::with_capacity(bytes.len());
    for bucket in &buckets {
        let records: Vec<usize> = bucket
            .iter()
            .copied()
            .filter(|record| !dropped.contains(record))
            .collect();
        kept.extend_from_slice(&(records.len() as u32).to_le_bytes());
        for record in records {
            kept.extend_from_slice(&bytes[record..record + RECORD]);
        }
    }
    *bytes = kept;
    Ok(())
}

/// The offsets of the records of each bucket.
fn buckets(bytes: &[u8]) -> Result<Vec<Vec<usize>>, Refusal> {
    let mut buckets = Vec::with_capacity(BUCKETS);
    let mut at = 0;
    for bucket in 0..BUCKETS {
        let Some(count) = bytes
            .get(at..at + 4)
            .map(|count| u32::from_le_bytes(count.try_into().expect("four bytes")) as usize)
        else {
            return Err(Refusal::Layout(vec![format!(
                "animdata: bucket {bucket} truncated"
            )]));
        };
        at += 4;
        let end = count
            .checked_mul(RECORD)
            .and_then(|size| at.checked_add(size));
        if end.is_none_or(|end| end > bytes.len()) {
            return Err(Refusal::Layout(vec![format!(
                "animdata: bucket {bucket} holds {count} records past the file's end"
            )]));
        }
        buckets.push((0..count).map(|record| at + record * RECORD).collect());
        at += count * RECORD;
    }
    Ok(buckets)
}
