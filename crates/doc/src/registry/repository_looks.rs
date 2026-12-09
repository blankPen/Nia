//! A project's name and icon belong to its repository, wherever it's cloned.
//!
//! A `repositoryLooks` row holds them, per-field LWW like every row, keyed by
//! a hash of the repository identity: that identity may name a subfolder, in
//! any spelling a path allows, and the room refuses a batch with an id outside
//! its alphabet.
//!
//! What a Space reads is decided here, on read, so every reader of the
//! registry (engine, client, desktop, mobile) sees one answer and nothing needs
//! migrating: the most recently set value, by clock, among the repository's
//! look row and the fields of its copies. Those fields still count because
//! older engines and Cloud runners (which may not write this kind) only ever
//! write there, and because they hold every choice made before this row
//! existed. A folder with no shareable identity reads its own fields, as ever.
//!
//! A write goes to the look row and to the one Space it was made on, in one
//! batch, so an older engine still sees it on that row.

use super::*;
use sha2::{Digest, Sha256};
use nia_proto::SpaceIcon;

const NAME: &str = "name";
const ICON: &str = "icon";
/// Written once, by the upsert that creates the row: what else carries its
/// clock was written at creation, not chosen later.
const CREATED_AT: &str = "createdAt";

/// The identity a look can be shared under. A `local:` identity is scoped to
/// one device's git dir, so nothing else can safely match it.
fn shared_identity(repository_id: Option<&str>) -> Option<&str> {
    repository_id.filter(|id| !id.is_empty() && !id.starts_with("local:"))
}

/// Point a chat at the Space that stands for its project (`copy_space_ids`):
/// its sessions then read under one project on every device, whichever of the
/// two rows they happened to be filed under.
pub(super) fn file_under(copies: &HashMap<String, String>, chat: &mut Chat) {
    let Some(space_id) = chat.space_id.as_deref() else {
        return;
    };
    if let Some(standing) = copies.get(space_id) {
        chat.space_id = Some(standing.clone());
    }
}

/// The look row of a repository. Hex, so always inside the room's id alphabet.
fn look_row_id(repository_id: &str) -> String {
    format!("{:x}", Sha256::digest(repository_id.as_bytes()))
}

/// One field's newest choice; a `None` value is a choice too (cleared).
struct Latest<T> {
    clock: String,
    value: Option<T>,
}

fn offer<T>(latest: &mut Option<Latest<T>>, clock: &str, value: Option<T>) {
    if latest.as_ref().is_none_or(|l| clock > l.clock.as_str()) {
        *latest = Some(Latest {
            clock: clock.to_owned(),
            value,
        });
    }
}

#[derive(Default)]
struct RepositoryLook {
    name: Option<Latest<String>>,
    icon: Option<Latest<SpaceIcon>>,
}

fn parse_name(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

/// (Leniently, as a Space reads it: a malformed icon is no choice at all.)
fn parse_icon(value: &Value) -> Option<SpaceIcon> {
    serde_json::from_value::<SpaceIcon>(value.clone())
        .ok()
        .and_then(|icon| icon.normalized().ok().flatten())
}

impl RepositoryLook {
    fn of_row(row: Option<&RegistryRow>) -> Self {
        let mut look = Self::default();
        let Some(row) = row else {
            return look;
        };
        // (A value this build can't read is passed over, never a lost row.)
        if let Some(clock) = row.clocks.get(NAME) {
            match row.fields.get(NAME) {
                None => offer(&mut look.name, clock, None),
                Some(value) => {
                    if let Some(name) = parse_name(value) {
                        offer(&mut look.name, clock, Some(name));
                    }
                }
            }
        }
        if let Some(clock) = row.clocks.get(ICON) {
            match row.fields.get(ICON) {
                None => offer(&mut look.icon, clock, None),
                Some(value) => {
                    if let Some(icon) = parse_icon(value) {
                        offer(&mut look.icon, clock, Some(icon));
                    }
                }
            }
        }
        look
    }

    /// What this copy's own row has to say. A field written by the row's
    /// creating upsert is no choice unless it says something: every create
    /// writes `name: null` on a fresh clock, which must not read as a clear
    /// made just now by the device that added the project.
    fn consider(&mut self, space: &Space, row: &RegistryRow) {
        let created = row.clocks.get(CREATED_AT);
        if let Some(clock) = row.clocks.get(NAME) {
            let chosen = created != Some(clock)
                || space.name.as_deref().is_some_and(|name| {
                    name != Space {
                        name: None,
                        ..space.clone()
                    }
                    .display_name()
                });
            if chosen {
                offer(&mut self.name, clock, space.name.clone());
            }
        }
        if let Some(clock) = row.clocks.get(ICON) {
            let malformed = row.fields.contains_key(ICON) && space.icon.is_none();
            if !malformed && (created != Some(clock) || space.icon.is_some()) {
                offer(&mut self.icon, clock, space.icon.clone());
            }
        }
    }

    /// With no choice made, a copy keeps its own fields (its folder's name).
    fn apply(&self, space: &mut Space) {
        if let Some(latest) = &self.name {
            space.name.clone_from(&latest.value);
        }
        if let Some(latest) = &self.icon {
            space.icon.clone_from(&latest.value);
        }
    }
}

impl RegistryDoc {
    /// The copies among the Space rows: rows of one `(deviceId, path)`.
    ///
    /// One device gets two rows for a folder when it mints a Space on a replica
    /// that hasn't heard from the room yet (the row the other devices already
    /// had then arrives next to it), or when a store is imported beside the
    /// rows a boot already wrote. Rows merge by id, so nothing in the merge
    /// ever collapses them — whoever reads must. The one that stands is the
    /// group's oldest (`createdAt`, `id` breaking the tie): the row its
    /// sessions were attached to first, on every device alike.
    ///
    /// Maps each copy's id to the id that stands for it. Empty when there is
    /// no copy to resolve.
    pub(super) fn copy_space_ids(&self) -> HashMap<String, String> {
        // (deviceId, path), createdAt, id — one entry per row.
        let mut rows: Vec<((String, String), i64, String)> = self
            .overlay_rows(KIND_SPACES)
            .iter()
            .filter_map(|row| {
                let value = self.row_value(KIND_SPACES, row);
                let device_id = value.get("deviceId").and_then(Value::as_str)?;
                let path = value.get("path").and_then(Value::as_str)?;
                let created_at = value
                    .get("createdAt")
                    .and_then(Value::as_i64)
                    .unwrap_or(i64::MAX);
                Some((
                    (device_id.to_owned(), path.to_owned()),
                    created_at,
                    row.id.clone(),
                ))
            })
            .collect();
        let mut standing: HashMap<(String, String), (i64, String)> = HashMap::new();
        for (group, created_at, id) in &rows {
            let position = (*created_at, id.clone());
            standing
                .entry(group.clone())
                .and_modify(|current| {
                    if position < *current {
                        *current = position.clone();
                    }
                })
                .or_insert(position);
        }
        rows.drain(..)
            .filter_map(|(group, _, id)| {
                let (_, keep) = standing.get(&group)?;
                (keep != &id).then(|| (id, keep.clone()))
            })
            .collect()
    }

    /// Point a chat at the Space that stands for its project (one read of the
    /// registry serves a whole list of chats).
    pub(super) fn file_under(&self, chat: &mut Chat) {
        if chat.space_id.is_none() {
            return;
        }
        let copies = self.copy_space_ids();
        file_under(&copies, chat);
    }

    /// Every Space as it reads: its repository's look over its own fields, with
    /// a copy reading as the row that stands for it.
    pub(super) fn spaces_with_looks(&self) -> Vec<Space> {
        let copies = self.copy_space_ids();
        let rows = self.overlay_rows(KIND_SPACES);
        let mut spaces: Vec<(Space, &RegistryRow)> = rows
            .iter()
            .filter(|row| !copies.contains_key(&row.id))
            .filter_map(|row| {
                let raw: crate::workspace::RawSpace =
                    serde_json::from_value(self.row_value(KIND_SPACES, row)).ok()?;
                Some((Space::from(raw), row))
            })
            .collect();
        // (By id first: two copies on one clock, which only migration seeds
        // can make, resolve alike on every device.)
        spaces.sort_by(|a, b| a.0.id.cmp(&b.0.id));

        let mut looks: HashMap<String, RepositoryLook> = HashMap::new();
        for (space, row) in &spaces {
            if let Some(identity) = shared_identity(space.repository_id.as_deref()) {
                looks
                    .entry(identity.to_owned())
                    .or_insert_with(|| {
                        let row = self.overlay_row(KIND_REPOSITORY_LOOKS, &look_row_id(identity));
                        RepositoryLook::of_row(row.as_ref())
                    })
                    .consider(space, row);
            }
        }
        spaces
            .into_iter()
            .map(|(mut space, _)| {
                if let Some(look) = shared_identity(space.repository_id.as_deref())
                    .and_then(|identity| looks.get(identity))
                {
                    look.apply(&mut space);
                }
                space
            })
            .collect()
    }

    /// One Space as it reads. (Its own row alone when it shares nothing; the
    /// row that stands for it when `space_id` is a copy.)
    pub(super) fn space_with_look(&self, space_id: &str) -> Option<Space> {
        let row = self.overlay_row(KIND_SPACES, space_id)?;
        let raw: crate::workspace::RawSpace = serde_json::from_value(self.row_value(KIND_SPACES, &row)).ok()?;
        let space = Space::from(raw);
        let mut spaces = self.spaces_with_looks();
        if let Some(position) = spaces.iter().position(|s| s.id == space_id) {
            return Some(spaces.swap_remove(position));
        }
        let position = spaces
            .iter()
            .position(|s| s.device_id == space.device_id && s.path == space.path)?;
        Some(spaces.swap_remove(position))
    }

    /// LWW set of `name` or `icon` from any device, on the Space it was made
    /// on and on its repository's look. `false` when no such Space.
    pub(super) fn write_look_field(&mut self, space_id: &str, field: &str, value: Value) -> bool {
        // A copy reads as the row that stands for it: write there, or the
        // choice is invisible everywhere.
        let space_id = match self.copy_space_ids().get(space_id) {
            Some(standing) => standing.clone(),
            None => space_id.to_owned(),
        };
        let Some(row) = self.overlay_row(KIND_SPACES, &space_id) else {
            return false;
        };
        let hlc = self.next_hlc();
        let op = |kind: &str, id: &str, op: OpKind| RowOp {
            kind: kind.to_owned(),
            id: id.to_owned(),
            op,
            set: Some(fields([(field, value.clone())])),
            hlc: hlc.clone(),
            clocks: None,
        };
        let mut ops = vec![op(KIND_SPACES, &space_id, OpKind::Update)];
        // A Space's name is user content: seal the copy on its own row, like
        // every other write (`write` does this for the plain setters).
        if private_field(KIND_SPACES, field)
            && let Some(set) = ops[0].set.as_mut()
            && let Some(value) = set.get_mut(field)
        {
            *value = self.codec.seal(field, value);
        }
        let identity = row.fields.get("repositoryId").and_then(Value::as_str);
        if let Some(identity) = shared_identity(identity) {
            // (An upsert: the first choice for a repository creates its row.)
            ops.push(op(
                KIND_REPOSITORY_LOOKS,
                &look_row_id(identity),
                OpKind::Upsert,
            ));
        }
        self.enqueue_ops(ops);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The room's `ID_RE` (relay/src/registry-core.ts).
    #[test]
    fn a_look_row_id_is_always_one_the_room_accepts() {
        let id = look_row_id("commit:abc:apps/my web/é");
        assert!(id.len() <= 256);
        assert!(
            id.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.:@/-".contains(&b))
        );
        assert_eq!(id, look_row_id("commit:abc:apps/my web/é"));
        assert_ne!(id, look_row_id("commit:abc"));
    }

    #[test]
    fn only_a_device_scoped_or_missing_identity_keeps_to_itself() {
        assert_eq!(shared_identity(Some("commit:abc")), Some("commit:abc"));
        assert_eq!(
            shared_identity(Some("commit:abc:apps/web")),
            Some("commit:abc:apps/web")
        );
        assert_eq!(
            shared_identity(Some("github.com/o/r")),
            Some("github.com/o/r")
        );
        assert_eq!(shared_identity(Some("local:abc")), None);
        assert_eq!(shared_identity(Some("")), None);
        assert_eq!(shared_identity(None), None);
    }
}
