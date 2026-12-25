//! Placement's rules (D9) as pure reads, apart from the restore that acts on them
//! (`tests/restore.rs`): the head's role, what a role takes from `pending`, the anchor, the match.

use std::collections::BTreeMap;

use lf_engine::InputSendParam;
use lf_rig::place::{anchor, find_match, head_role, placed};
use lf_rig::{
    Disposition, HeadRole, InstallToken, Match, Place, PlateState, PlateView, PluginRecord, PluginRefView, RigRecord, RigView, Role, UnitBody, UnitId,
    UnitKind, UnitRecord,
};

fn fx(id: UnitId, kind: UnitKind) -> UnitRecord {
    UnitRecord { id, body: UnitBody::Builtin { kind, params: None }, bypass: None }
}

fn plug(id: UnitId, path: &str) -> UnitRecord {
    let plugin = PluginRefView { format: "clap".into(), path: path.into(), id: "com.example".into() };
    UnitRecord { id, body: UnitBody::Plugin(PluginRecord { plugin, name: None }), bypass: None }
}

fn plate(unit: &UnitRecord, token: InstallToken, state: PlateState, applied: bool, source: bool) -> PlateView {
    let (kind, plugin) = match &unit.body {
        UnitBody::Plugin(p) => (UnitKind::Plugin, Some(p.plugin.clone())),
        UnitBody::Builtin { kind, .. } => (*kind, None),
    };
    PlateView { id: unit.id, added_by: token, kind, plugin, name: String::new(), params: None, bypass: false, source, state, applied, failed_add: state == PlateState::Failed }
}

#[test]
fn head_role_by_kind_applied_source_or_hold() {
    let none = BTreeMap::new();
    assert_eq!(head_role(&[], &none, &[]), HeadRole::Known(Role::Input), "an empty chain is input-fed");
    assert_eq!(head_role(&[fx(1, UnitKind::Synth)], &none, &[]), HeadRole::Known(Role::Source));
    assert_eq!(head_role(&[fx(1, UnitKind::Echo)], &none, &[]), HeadRole::Known(Role::Input));

    let p = plug(1, "a.clap");
    let mut d = BTreeMap::from([(1, Disposition::Queued)]);
    assert_eq!(head_role(std::slice::from_ref(&p), &d, &[]), HeadRole::Wait);
    d.insert(1, Disposition::Restored { token: 7 });
    assert_eq!(head_role(std::slice::from_ref(&p), &d, &[plate(&p, 7, PlateState::Waiting, false, true)]), HeadRole::Wait);
    assert_eq!(head_role(std::slice::from_ref(&p), &d, &[plate(&p, 7, PlateState::Seated, true, true)]), HeadRole::Known(Role::Source));
    d.insert(1, Disposition::Held { why: String::new(), token: None });
    assert_eq!(head_role(std::slice::from_ref(&p), &d, &[]), HeadRole::Keep);
    d.insert(1, Disposition::Forgotten);
    assert_eq!(head_role(&[p, fx(2, UnitKind::Synth)], &d, &[]), HeadRole::Known(Role::Source), "the next unit decides");
}

/// A send's record as the page writes it, parsed through the record's JSON (D12), so a stored default
/// compares as the engine's own.
fn send(id: UnitId, kind: &str, params: &str, bypass: bool) -> UnitRecord {
    let text = format!(r#"{{"version":1,"slots":[{{"units":[{{"id":{id},"kind":"{kind}","params":{params},"bypass":{bypass}}}]}},{{}}]}}"#);
    RigRecord::read(text.as_bytes()).expect("a v1 record").slots[0].units.remove(0)
}

fn ott(id: UnitId, params: &str, bypass: bool) -> UnitRecord {
    send(id, "ott", params, bypass)
}

/// The other sends worked on the live input alone: behind a source each one the player changed keeps its
/// values, switched off; one at its defaults is dropped, on or off.
#[test]
fn a_source_takes_every_tuned_send_switched_off() {
    let tuned = [
        ("ring", r#"{"ringFreq":300,"ringLevel":0.5}"#),
        ("echo", r#"{"echoTime":1,"echoFeedback":0.6,"echoLevel":0.5}"#),
        ("reverb", r#"{"reverbLevel":0.2}"#),
    ];
    let untouched = [
        ("ring", r#"{"ringFreq":440,"ringLevel":0.5}"#),
        ("echo", r#"{"echoTime":1,"echoFeedback":0.4,"echoLevel":0.5}"#),
        ("reverb", r#"{"reverbLevel":0.5}"#),
        ("echo", r#"{"reverbLevel":0.2}"#), // another kind's value is none of its own
    ];
    for off in [false, true] {
        let of = |sends: &[(&str, &str)], bypass| (1..).zip(sends).map(|(id, (kind, params))| send(id, kind, params, bypass)).collect::<Vec<_>>();
        assert_eq!(placed(&of(&tuned, off), Role::Source), of(&tuned, true), "stored off: {off}");
        assert!(placed(&of(&untouched, off), Role::Source).is_empty(), "stored off: {off}");
    }
}

#[test]
fn a_source_takes_an_ott_that_is_on_or_tuned() {
    let pending = [fx(2, UnitKind::Ott), fx(3, UnitKind::Ring), fx(4, UnitKind::Echo)];
    assert_eq!(placed(&pending, Role::Input), pending);
    assert_eq!(placed(&pending, Role::Source), [fx(2, UnitKind::Ott)], "an OTT that is on, the others at their defaults dropped");

    // Off at the engine's defaults, written whole, as `{}` or with none listed: nothing to lose, dropped.
    let defaults = r#"{"ottDepth":0.5,"ottTime":0.5,"ottUpward":1,"ottDownward":1}"#;
    for off in [ott(1, defaults, true), ott(1, "{}", true), UnitRecord { bypass: Some(true), ..fx(1, UnitKind::Ott) }] {
        assert!(placed(&[off.clone()], Role::Source).is_empty(), "{off:?}");
    }
    let engine = [InputSendParam::OttDepth, InputSendParam::OttTime, InputSendParam::OttUpward, InputSendParam::OttDownward].map(|p| p.range().2);
    assert_eq!(engine, [0.5, 0.5, 1.0, 1.0], "the defaults above are the engine's");

    // Off with any of its four values moved: kept, still off, its values as stored.
    for tuned in [
        r#"{"ottDepth":0.8}"#,
        r#"{"ottDepth":0.5,"ottTime":0.5,"ottUpward":1,"ottDownward":0.25}"#,
        r#"{"ottTime":0.75}"#,
        r#"{"ottUpward":0}"#,
        r#"{"ottDepth":0.5000005}"#,
    ] {
        let off = ott(1, tuned, true);
        let kept = placed(&[off.clone(), fx(3, UnitKind::Ring)], Role::Source);
        assert_eq!(kept, [off.clone()], "{tuned}");
        assert!(kept[0].bypassed(), "{tuned}: still off");
    }
}

#[test]
fn anchor_lists_record_units_before_it_still_kept() {
    let units = [fx(1, UnitKind::Echo), fx(2, UnitKind::Ring), fx(3, UnitKind::Reverb)];
    let d = BTreeMap::from([(1, Disposition::Queued), (2, Disposition::Forgotten), (3, Disposition::Queued)]);
    assert_eq!(anchor(&units, &d, 0), Place::After(vec![]));
    assert_eq!(anchor(&units, &d, 2), Place::After(vec![1]));
}

#[test]
fn match_by_slot_id_kind_and_identity() {
    let p = plug(5, "a.clap");
    let at = |slot: usize, plate: PlateView| {
        let mut view = RigView::default();
        view.slots[slot].push(plate);
        view
    };
    assert_eq!(find_match(0, &p, &at(0, plate(&p, 9, PlateState::Seated, true, false))), Match::Matched(9));
    // A live plate of the unit that has not applied is not the unit yet (CP3a r1): it holds the id.
    assert_eq!(find_match(0, &p, &at(0, plate(&p, 9, PlateState::Loading, false, false))), Match::Taken, "loading, not yet applied");
    assert_eq!(find_match(0, &p, &at(0, plate(&p, 9, PlateState::Waiting, false, false))), Match::Taken, "waiting, not yet applied");
    assert_eq!(find_match(0, &p, &at(1, plate(&p, 9, PlateState::Seated, true, false))), Match::Taken, "the other slot");
    assert_eq!(find_match(0, &p, &at(0, plate(&plug(5, "b.clap"), 9, PlateState::Seated, true, false))), Match::Taken, "another plugin");
    assert_eq!(find_match(0, &p, &at(0, plate(&fx(5, UnitKind::Echo), 9, PlateState::Seated, true, false))), Match::Taken, "another kind");
    assert_eq!(find_match(0, &p, &at(0, plate(&p, 9, PlateState::Leaving, true, false))), Match::Taken, "leaving");
    assert_eq!(find_match(0, &p, &at(0, plate(&p, 9, PlateState::Failed, false, false))), Match::Free, "a failed add is replaced");
    assert_eq!(find_match(0, &p, &RigView::default()), Match::Free);
}

#[test]
fn a_held_builtin_head_keeps_pending() {
    let d = BTreeMap::from([(1, Disposition::Held { why: String::new(), token: None })]);
    assert_eq!(head_role(&[fx(1, UnitKind::Synth), fx(2, UnitKind::Echo)], &d, &[]), HeadRole::Keep);
}

/// A SYNTH head is a source once its add answered (seated or matched); until then it waits, as a host
/// may still hold it. A built-in effect head is known at once, whatever its add's state.
#[test]
fn a_synth_head_waits_for_its_add_and_an_effect_head_does_not() {
    let synth = [fx(1, UnitKind::Synth)];
    for waiting in [Disposition::Queued, Disposition::Issued { token: None }, Disposition::Issued { token: Some(7) }] {
        assert_eq!(head_role(&synth, &BTreeMap::from([(1, waiting.clone())]), &[]), HeadRole::Wait, "{waiting:?}");
    }
    for answered in [Disposition::Restored { token: 7 }, Disposition::Matched { token: 7 }] {
        assert_eq!(head_role(&synth, &BTreeMap::from([(1, answered.clone())]), &[]), HeadRole::Known(Role::Source), "{answered:?}");
    }
    assert_eq!(head_role(&[fx(1, UnitKind::Reverb)], &BTreeMap::from([(1, Disposition::Queued)]), &[]), HeadRole::Known(Role::Input));
}
