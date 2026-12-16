//! BackupDrawer: a CloudNativePG backup run or a volume snapshot.

use super::*;

impl RigelApp {
    pub(super) fn backup_drawer(&self, other: &'static str, key: &Key, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.store;
        let mut parts = Parts::new();
        let Some(v) = s.of(other).get(key) else { return self.drawer_gone(cx) };
        parts.raw = Some(v);
        use crate::backups as b;
        let now = chrono::Utc::now();
        let sm = b::summarize(other, v, now);
        parts.color = match sm.group {
            0 => t::bad(),
            1 => t::accent(),
            _ => t::ok(),
        };
        let is_run = other == b::BACKUPS;
        let cluster = b::cluster_of(s, other, &key.0, v);
        let db = b::database(other, v);
        let status = b::backup_status(panels::js(v, &["status", "phase"]));
        parts.sub = if is_run && status == b::Status::Completed {
            let fin = b::finished_at(v).map(|t| t.with_timezone(&chrono::Local).format("%b %-d at %-H:%M").to_string()).unwrap_or_default();
            let took = b::duration_secs(v).filter(|d| *d > 0).map(|d| format!(" in {}", crate::ui::ago_words(now - chrono::Duration::seconds(d), now).trim_end_matches(" ago"))).unwrap_or_default();
            format!("Completed {fin}{took}")
        } else if is_run && status == b::Status::Failed {
            format!("Failed {}", b::when_text(b::event_time(other, v)).to_lowercase())
        } else if !is_run {
            let pvc = panels::js(v, &["spec", "source", "persistentVolumeClaimName"]);
            let size = panels::js(v, &["status", "restoreSize"]);
            format!("Snapshot of {}{}", if pvc.is_empty() { "a volume" } else { pvc }, if size.is_empty() { String::new() } else { format!(", {size}") })
        } else {
            sm.reason.clone().unwrap_or_default()
        };
        // Back up the same database again (the cnpg kubectl plugin).
        let again = cluster.map(|c| {
            let name = panels::js(c, &["metadata", "name"]).to_string();
            Action {
                label: Some(format!("Back up {name}")),
                args: Some(vec!["cnpg".into(), "backup".into(), name, "-n".into(), key.0.clone()]),
                destructive: Some(false),
                ..Action::named("command", "", "")
            }
        });
        let prompt = b::ask_prompt(other, &key.0, &key.1, sm.group == 0);
        parts.buttons = parts.buttons.child(ui::button("bk-ask", Some("sparkles"), "Ask Rigel").on_click(cx.listener(move |this, _, _, cx| this.ask_rigel(prompt.clone(), cx))));
        let restore = if is_run { b::restore_manifest(cluster, &key.0, &key.1, v, now) } else { None };
        if let Some(m) = restore.clone() {
            let a = Action { label: Some(format!("Restore {db} from {} into a new database", key.1)), manifest: Some(m), ..Action::named("applyManifest", "", "") };
            parts.buttons = parts.buttons.child(self.action_button("bk-restore", "history", "Restore", a, cx));
        }
        let loc = if is_run { b::location(v) } else { None };
        if let Some(l) = loc.clone() {
            parts.buttons = parts.buttons.child(ui::button("bk-copy", Some("copy"), "Copy location").on_click(cx.listener(move |_, _, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(l.clone()));
            })));
        }
        if let Some((head, detail)) = sm.problem.clone() {
            let mut pb = div()
                .m(px(20.))
                .mb(px(0.))
                .p(px(12.))
                .rounded(px(8.))
                .bg(t::bad().alpha(0.08))
                .border_1()
                .border_color(t::bad().alpha(0.3))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(sans(13.).font_weight(FontWeight::SEMIBOLD).text_color(t::bad()).child(head))
                .child(sans(12.).text_color(t::fg2()).child(detail));
            if let Some(a) = again.clone() {
                pb = pb.child(div().flex().pt(px(4.)).child(self.action_button("bk-again", "database", "Back up again", a, cx)));
            }
            parts.body = parts.body.child(pb);
        }
        let mut facts = kv_list();
        if is_run {
            if let Some(c) = cluster {
                let target = (b::CLUSTERS, (key.0.clone(), panels::js(c, &["metadata", "name"]).to_string()));
                facts = facts.child(kv("Database", self.nav_link("database", db.clone(), Panel::Databases, target, cx).into_any_element()));
            } else {
                facts = facts.child(kv_text("Database", &db));
            }
            let from = panels::js(v, &["status", "instanceID", "podName"]);
            if !from.is_empty() {
                let primary = cluster.map(|c| panels::js(c, &["status", "currentPrimary"])).unwrap_or_default();
                let role = if primary.is_empty() { "" } else if primary == from { ", the primary" } else { ", a replica" };
                facts = facts.child(kv_text("Taken from", &format!("{from}{role}")));
            }
            facts = facts.child(kv_text("Method", b::method_label(panels::js(v, &["spec", "method"]))));
            if let Some(l) = &loc {
                facts = facts.child(kv("Saved to", mono(12.).flex_1().child(l.clone()).into_any_element()));
            }
            if status == b::Status::Completed && b::continuous_archiving(cluster) {
                if let Some(f) = b::finished_at(v) {
                    facts = facts.child(kv_text("Can restore to", &format!("Any point from {} to now", f.with_timezone(&chrono::Local).format("%b %-d, %-H:%M"))));
                }
            }
            if let Some(u) = b::kept_until(cluster, v) {
                facts = facts.child(kv_text("Kept until", &format!("{}, then deleted", u.with_timezone(&chrono::Local).format("%b %-d"))));
            }
        } else {
            let pvc = panels::js(v, &["spec", "source", "persistentVolumeClaimName"]);
            if !pvc.is_empty() {
                let target = ("persistentvolumeclaims", (key.0.clone(), pvc.to_string()));
                facts = facts.child(kv("Volume claim", self.nav_link("hard-drive", pvc.to_string(), Panel::Storage, target, cx).into_any_element()));
            }
            let class = panels::js(v, &["spec", "volumeSnapshotClassName"]);
            if !class.is_empty() {
                facts = facts.child(kv_text("Snapshot class", class));
            }
            let size = panels::js(v, &["status", "restoreSize"]);
            if !size.is_empty() {
                facts = facts.child(kv_text("Size", size));
            }
            facts = facts.child(kv_text("Taken", &ago(b::event_time(other, v))));
        }
        parts.body = parts.body.child(section(if is_run { "Backup" } else { "Snapshot" }, facts));
        if restore.is_some() {
            parts.body = parts.body.child(section(
                "Restoring",
                sans(12.).text_color(t::fg2()).child(format!(
                    "Restore creates a new database from this backup and leaves {db} as it is, so you can check the copy before switching apps to it. You'll see the manifest before anything is created."
                )),
            ));
        }
        // Newer runs of the same database.
        let mine = b::event_time(other, v);
        let mut newer: Vec<(&'static str, crate::model::Key, Option<chrono::DateTime<chrono::Utc>>)> = b::events(s)
            .into_iter()
            .filter(|(k2, key2)| !(*k2 == other && key2 == key))
            .filter_map(|(k2, key2)| {
                let v2 = s.of(k2).get(&key2)?;
                let t2 = b::event_time(k2, v2);
                (b::database(k2, v2) == db && t2 > mine).then_some((k2, key2, t2))
            })
            .collect();
        newer.sort_by(|a, b2| b2.2.cmp(&a.2));
        if !newer.is_empty() {
            let mut list = div().flex().flex_col().rounded(px(8.)).border_1().border_color(t::border_strong()).overflow_hidden();
            for (i, (k2, key2, t2)) in newer.into_iter().take(5).enumerate() {
                let v2 = &s.of(k2)[&key2];
                let sm2 = b::summarize(k2, v2, now);
                let c2 = match sm2.group {
                    0 => t::bad(),
                    1 => t::accent(),
                    _ => t::ok(),
                };
                let target: RowId = (k2, key2);
                list = list.child(
                    div()
                        .id(SharedString::from(format!("bk-newer-{i}")))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(9.))
                        .when(i > 0, |d| d.border_t_1().border_color(t::border_strong()))
                        .cursor_pointer()
                        .hover(|d| d.bg(t::white_a(0x0f)))
                        .child(dot(c2, false).size(px(6.)))
                        .child(sans(12.).font_weight(FontWeight::SEMIBOLD).w(px(120.)).child(b::when_text(t2)))
                        .child(sans(12.).flex_1().text_color(t::fg2()).child(sm2.status.unwrap_or("Completed")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select(Some(target.clone()));
                            cx.notify();
                        })),
                );
            }
            parts.body = parts.body.child(section("Newer backups", list));
        }
        self.finish_drawer(other, key, parts, cx)
    }
}
