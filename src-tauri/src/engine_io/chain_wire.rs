//! The native chain wire shared by the Windows and JACK hosts.
use std::fmt;
use lf_engine::{grid::Frame, UnitId, UnitKind, UnitParam};
use serde::de::{Error as _, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A plugin's identity, as the scan names it (`format`, `path`, `id`): the tone store's identity, so a
/// unit's plugin and its tone are one key.
pub(crate) type PluginRef = crate::host::tone::ToneIdentity;

/// One slot's chain as applied (the feed's `chains`, on a reset frame and when the revision moved):
/// its units in order, their latencies' sum (bypassed ones included), and whether an edit waits for a
/// take to end.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChainState {
    /// Saved units of it are still on their way back, with no plate yet (`rig/mod.rs` `Rig::report`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub restoring: bool,
    pub units: Vec<UnitState>,
    pub latency: Frame,
    pub held: bool,
    /// A unit of it is out of the engine and on its way back: no REC may start a take (`Model::reseating`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reseating: bool,
}

/// A plate's state on the wire (lowercase).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlateState {
    Loading,
    Waiting,
    Seated,
    Leaving,
    Failed,
}

/// A unit as the engine applied it. `plugin` for a plugin, `params` for a built-in; the flags are
/// present only when true.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnitState {
    pub id: UnitId,
    #[serde(with = "kind_key")]
    pub kind: UnitKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<WireParams>,
    pub bypass: bool,
    pub source: bool,
    pub name: String,
    pub latency: Frame,
    pub state: PlateState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// `failed` by a park: withdrawn, its seat kept with its place and latency.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub parked: bool,
    /// An edit of this unit waits for a take to end.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
    /// `loading` or `waiting` by a reload: the old instance stays seated until the new one lands.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reloading: bool,
}

/// What restores a unit (`chain_add`'s `spec`, the TS `UnitSpec`): `{kind:"plugin", plugin}` or a
/// built-in's `{kind, params?}`, each with an optional `bypass`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnitSpec {
    #[serde(with = "kind_key")]
    pub kind: UnitKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<WireParams>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bypass: bool,
}

/// A built-in's params on the wire: an object of their keys (`UnitParam::key`), in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WireParams(pub Vec<(UnitParam, f64)>);

impl Serialize for WireParams {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(Some(self.0.len()))?;
        for (param, value) in &self.0 {
            map.serialize_entry(param.key(), value)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for WireParams {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Keys;
        impl<'de> Visitor<'de> for Keys {
            type Value = WireParams;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an object of unit parameter keys and numbers")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<WireParams, A::Error> {
                let mut params = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, f64>()? {
                    let param = UnitParam::from_key(&key).ok_or_else(|| A::Error::custom(format!("unknown unit parameter {key:?}")))?;
                    params.push((param, value));
                }
                Ok(WireParams(params))
            }
        }
        d.deserialize_map(Keys)
    }
}

/// A [`UnitKind`] as its wire key: `plugin`, `ott`, `echo`, `reverb`, `ring`, `synth`.
mod kind_key {
    use lf_engine::UnitKind;
    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serializer};

    const KEYS: [(UnitKind, &str); 6] = [
        (UnitKind::Plugin, "plugin"),
        (UnitKind::Ott, "ott"),
        (UnitKind::Echo, "echo"),
        (UnitKind::Reverb, "reverb"),
        (UnitKind::Ring, "ring"),
        (UnitKind::Synth, "synth"),
    ];

    pub(super) fn serialize<S: Serializer>(kind: &UnitKind, s: S) -> Result<S::Ok, S::Error> {
        let key = KEYS.iter().find(|(k, _)| k == kind).map(|(_, key)| *key).expect("every unit kind has a key");
        s.serialize_str(key)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<UnitKind, D::Error> {
        let key = String::deserialize(d)?;
        KEYS.iter().find(|(_, k)| *k == key).map(|(kind, _)| *kind).ok_or_else(|| D::Error::custom(format!("unknown unit kind {key:?}")))
    }
}
