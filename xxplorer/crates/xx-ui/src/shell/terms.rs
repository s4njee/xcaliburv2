//! The terms of a search (V12): a chip for each over the results, which a click takes out, and
//! what the term being typed could become, in a list under the field.

use gpui::SharedString;
use mkit::button::{Button, Size as ButtonSize, Variant};
use xx_search::terms::{Completion, Part, completions, parts, without};

use super::*;

/// How many completions the list under the field shows.
const OFFERED: usize = 6;

/// What a filter is called.
fn title(key: &str) -> &'static str {
    match key {
        "kind" => "Kind",
        "modified" => "Modified",
        "size" => "Size",
        "tag" => "Tag",
        "in" => "In",
        "ext" => "Extension",
        "content" => "Contains",
        "path" => "Path",
        "hidden" => "Hidden",
        "comment" => "Comment",
        "author" => "Author",
        "camera" => "Camera",
        _ => "Name",
    }
}

/// `this-week` as "This week". Names, tags and folders stay as they were written.
fn spoken(key: &str, value: &str) -> String {
    match key {
        "kind" if value.eq_ignore_ascii_case("diskimage") => "Disk image".into(),
        "kind" | "modified" | "size" | "hidden" => {
            let value = if value.contains(|c: char| c.is_ascii_digit()) {
                value.to_owned()
            } else {
                value.replace('-', " ")
            };
            let mut letters = value.chars();
            match letters.next() {
                Some(first) => first.to_uppercase().chain(letters).collect(),
                None => value,
            }
        }
        _ => value.to_owned(),
    }
}

fn label(part: &Part) -> String {
    let said = match part.key {
        Some(key) => format!("{}: {}", title(key), spoken(key, &part.value)),
        None => format!("“{}”", part.value),
    };
    if part.negated {
        format!("Not {said}")
    } else {
        said
    }
}

impl Shell {
    fn completions(&self, cx: &App) -> Vec<Completion> {
        let tags: Vec<_> = crate::tags::list(cx)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        completions(self.search.read(cx).query(), &tags, OFFERED)
    }

    /// Put `text` in the field, and run it if a search is on screen or `run` says so.
    fn change_search(&mut self, text: String, run: bool, cx: &mut Context<Self>) {
        self.search
            .update(cx, |field, cx| field.set_query(text.clone(), cx));
        if text.trim().is_empty() {
            self.end_search(cx);
            self.listing.set_filter("");
        } else if run || self.is_searching() {
            self.start_search(&text, cx);
        } else {
            self.listing.set_filter(&text);
        }
        self.publish(cx);
        cx.notify();
    }

    fn accept_completion(
        &mut self,
        completion: &Completion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if completion.value.is_empty() {
            // A value comes next: the list offers some.
            self.search
                .update(cx, |field, cx| field.set_query(completion.text.clone(), cx));
            cx.notify();
        } else {
            self.change_search(completion.text.clone(), true, cx);
        }
        self.focus_search(window, cx);
    }

    /// Tab in the search field takes the first completion. Without one it moves on as ever.
    pub(super) fn complete_search(
        &mut self,
        _: &CompleteSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.completions(cx).into_iter().next() {
            Some(first) => self.accept_completion(&first, window, cx),
            None => cx.propagate(),
        }
    }

    /// The list under the field, while it is being typed in.
    pub(super) fn render_completions(
        &self,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let offered = self.completions(cx);
        if offered.is_empty() {
            return None;
        }
        let rows = offered.into_iter().enumerate().map(|(index, one)| {
            let value = match &*one.value {
                "" => "…".to_owned(),
                value => spoken(one.key, value),
            };
            let label = format!("{}: {value}", title(one.key));
            div()
                .id(("completion", index))
                .role(Role::Button)
                .aria_label(SharedString::from(label))
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(28.))
                .px(px(8.))
                .rounded(p.corner(4.))
                .cursor_pointer()
                .hover(|s| s.bg(p.hover))
                .child(div().text_color(p.text_muted).child(title(one.key)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(value),
                )
                .when(index == 0, |d| {
                    d.child(
                        div()
                            .text_size(px(11.))
                            .text_color(p.text_muted)
                            .child("Tab"),
                    )
                })
                // Before the field loses the keyboard, which would close the list.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        window.prevent_default();
                        this.accept_completion(&one, window, cx);
                    }),
                )
        });
        let list = div()
            .id("search-completions")
            .role(Role::Group)
            .aria_label("Suggestions")
            .occlude()
            .w(px(240.))
            .mt(px(4.))
            .p(px(4.))
            .rounded(p.corner(8.))
            .border_1()
            .border_color(p.border)
            .bg(p.elevated_surface)
            .shadow_md()
            .text_size(px(13.))
            .text_color(p.text)
            .children(rows);
        Some(
            div()
                .absolute()
                .left_0()
                .top_full()
                .child(
                    gpui::deferred(
                        gpui::anchored()
                            .snap_to_window_with_margin(px(8.))
                            .child(list),
                    )
                    .with_priority(2),
                )
                .into_any_element(),
        )
    }

    /// The query's terms as chips, once it has a filter. A click takes one out.
    pub(super) fn render_terms(&self, p: Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let text = self.search.read(cx).query().to_owned();
        let terms = parts(&text, &xx_search::now());
        let whole = |part: &&Part| part.key.is_some() && !part.value.is_empty();
        if !terms.iter().any(|part| whole(&part)) {
            return None;
        }
        // Not about a term that is still being typed.
        let typing = !self.completions(cx).is_empty();
        let wrong = (terms.iter().take(terms.len() - usize::from(typing)))
            .filter(whole)
            .find_map(|part| part.wrong.clone());
        let chips = terms.iter().enumerate().filter_map(|(index, part)| {
            if part.value.is_empty() || part.wrong.is_some() {
                return None;
            }
            let text = text.clone();
            let label = label(part);
            Some(
                Button::new(format!("{label} ×"))
                    .id(index)
                    .size(ButtonSize::Small)
                    .variant(Variant::Secondary)
                    .aria_label(format!("Remove {label}"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.change_search(without(&text, index), false, cx);
                    })),
            )
        });
        Some(
            div()
                .id("search-terms")
                .role(Role::Group)
                .aria_label("Search terms")
                .flex_none()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .py(px(4.))
                .px(px(12.))
                .border_b_1()
                .border_color(p.border)
                .children(chips)
                .children(wrong.map(|why| {
                    div()
                        .text_size(px(12.))
                        .text_color(p.danger)
                        .child(SharedString::from(why))
                }))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chips_in_words() {
        let text = "report -kind:diskimage modified:this-week size:>1GB tag:to-do in:~/a \
                    modified:2026-11 -draft";
        let labels: Vec<_> = parts(text, &xx_search::now()).iter().map(label).collect();
        assert_eq!(
            labels,
            [
                "“report”",
                "Not Kind: Disk image",
                "Modified: This week",
                "Size: >1GB",
                "Tag: to-do",
                "In: ~/a",
                "Modified: 2026-11",
                "Not “draft”",
            ]
        );
    }

    #[gpui::test]
    fn taking_a_chip_out_searches_again(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        cx.update(|cx| {
            crate::settings::install(Default::default(), cx);
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
        });
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(path, cx));
        visual.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let running = |shell: &Shell| shell.searching.as_ref().map(|run| run.text.clone());
                shell.change_search("a kind:image".into(), false, cx);
                assert_eq!(running(shell), None, "only typed so far");
                shell.change_search("a kind:image".into(), true, cx);
                assert_eq!(running(shell).as_deref(), Some("a kind:image"));
                shell.change_search(without("a kind:image", 0), false, cx);
                assert_eq!(running(shell).as_deref(), Some("kind:image"));
                shell.change_search(without("kind:image", 0), false, cx);
                assert_eq!(running(shell), None);
                // `in:` with a path is where a saved search looks too.
                shell.change_search("a in:/usr".into(), true, cx);
                assert_eq!(shell.saved_search_folder(cx), Path::new("/usr"));
                shell.change_search(String::new(), false, cx);
                assert_eq!(shell.search.read(cx).query(), "");
            });
        });
    }
}
