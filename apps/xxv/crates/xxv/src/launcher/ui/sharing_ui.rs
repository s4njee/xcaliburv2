use super::*;

const PERMISSIONS: [(&str, &str); 12] = [
    ("view", "View"),
    ("control", "Control"),
    ("audio", "Audio"),
    ("clipboard", "Clipboard"),
    ("files", "Files"),
    ("gamepad", "Gamepad"),
    ("open", "Open links"),
    ("chat", "Chat"),
    ("apps", "Apps"),
    ("wake", "Wake"),
    ("curtain", "Curtain"),
    ("microphone", "Microphone"),
];

fn granted(device: &Device, permission: &str) -> bool {
    let contains = |name: &str| device.permissions.iter().any(|grant| grant == name);
    match permission {
        "clipboard" => contains("clipboard-read") && contains("clipboard-write"),
        "files" => contains("file-send") && contains("file-receive"),
        name => contains(name),
    }
}

impl Launcher {
    fn change_grant(&mut self, device: &Device, permission: &str, cx: &mut Context<Self>) {
        let enabled = !granted(device, permission);
        let fingerprint = device.fingerprint.clone();
        let permission = permission.to_owned();
        self.server_action(cx, move || {
            sharing::grant(&fingerprint, &permission, enabled)
        });
    }

    pub(super) fn device_action(
        &mut self,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((fingerprint, operation)) = value.split_once(':')
            && let Some(device) = self
                .devices
                .iter()
                .find(|d| d.fingerprint == fingerprint)
                .cloned()
        {
            if operation == "revoke" {
                self.open_dialog(Dialog::Revoke(device), "", window, cx);
            } else if PERMISSIONS.iter().any(|(id, _)| *id == operation) {
                self.change_grant(&device, operation, cx);
            }
        }
    }

    pub(super) fn sharing_page(
        &self,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let on = match &self.sharing {
            Sharing::On(server) => Some(server),
            _ => None,
        };
        div()
            .id("sharing-page")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .p(px(p.space_20))
            .gap(px(p.space_16))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(p.space_8))
                    .child(dot(if on.is_some() { "Online" } else { "–" }, p))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.sharing.label()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(p.space_8))
                    .when(matches!(self.sharing, Sharing::Off), |d| {
                        d.child(action(
                            cx,
                            "start-sharing",
                            "Start sharing",
                            bb::Button::Primary,
                            p,
                            |this, _, cx| this.server_action(cx, sharing::start),
                        ))
                    })
                    .when(on.is_some(), |d| {
                        d.child(action(
                            cx,
                            "stop-sharing",
                            "Stop sharing",
                            bb::Button::Default,
                            p,
                            |this, _, cx| this.server_action(cx, sharing::stop),
                        ))
                    })
                    .when_some(on, |d, server| {
                        let paused = server.paused_until.is_some();
                        d.child(action(
                            cx,
                            "pause-sharing",
                            if paused {
                                "Resume sharing"
                            } else {
                                "Stop sharing for an hour"
                            },
                            bb::Button::Default,
                            p,
                            move |this, _, cx| {
                                this.server_action(
                                    cx,
                                    if paused {
                                        sharing::resume
                                    } else {
                                        sharing::pause
                                    },
                                );
                            },
                        ))
                    })
                    .when_some(self.sign_in, |d, installed| {
                        d.child(action(
                            cx,
                            "sign-in-sharing",
                            if installed {
                                "Start when I sign in · On"
                            } else {
                                "Start when I sign in · Off"
                            },
                            bb::Button::Default,
                            p,
                            |this, _, cx| this.change_sign_in(cx),
                        ))
                    })
                    .child(action(
                        cx,
                        "open-server-log",
                        "Open the log",
                        bb::Button::Ghost,
                        p,
                        |this, _, cx| {
                            this.background(cx, sharing::log_path, |this, result, cx| {
                                match result {
                                    Ok(path) if path.is_file() => cx.reveal_path(&path),
                                    Ok(_) => {
                                        this.notice =
                                            Some("No sessions have been recorded yet.".into())
                                    }
                                    Err(error) => this.notice = Some(error.to_string()),
                                }
                                cx.notify();
                            })
                        },
                    )),
            )
            .when_some(on, |d, server| {
                d.child(div().text_color(p.text_muted).child(format!(
                    "{} · port {} · {}",
                    server.name,
                    server.port,
                    server.fingerprint.chars().take(12).collect::<String>()
                )))
                .when_some(server.pending.as_ref(), |d, pending| {
                    d.child(self.pairing_request(pending, p, cx))
                })
                .when_some(server.viewer.as_ref(), |d, viewer| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(p.space_8))
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .child(format!("{viewer} is connected"))
                                    .when_some(server.stream.as_ref(), |d, stream| {
                                        d.child(
                                            div().text_color(p.text_muted).child(stream.clone()),
                                        )
                                    }),
                            )
                            .child(action(
                                cx,
                                "kick-viewer",
                                "Disconnect",
                                bb::Button::Default,
                                p,
                                |this, _, cx| {
                                    this.server_action(cx, sharing::kick);
                                },
                            )),
                    )
                })
                .when(!server.watchers.is_empty(), |d| {
                    d.child(
                        div()
                            .text_color(p.text_muted)
                            .child(format!("Also watching: {}", server.watchers.join(", "))),
                    )
                })
                .when(server.paused_until.is_none(), |d| {
                    d.child(self.invitation(p, cx))
                })
                .child(
                    div()
                        .border_t_1()
                        .border_color(p.border_default)
                        .pt(px(p.space_12))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Paired devices"),
                )
                .when(self.devices.is_empty(), |d| {
                    d.child(div().text_color(p.text_muted).child("No paired devices"))
                })
                .children(
                    self.devices
                        .iter()
                        .map(|device| self.device_row(device, p, cx)),
                )
            })
    }

    fn invitation(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        match &self.invitation {
            Some((pin, expiry)) => {
                let remaining = expiry.saturating_duration_since(Instant::now());
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(p.space_8))
                    .child("Invitation PIN")
                    .child(
                        div()
                            .font_family(p.mono)
                            .text_color(p.accent_text)
                            .child(pin.as_str().to_owned()),
                    )
                    .child(div().text_color(p.text_secondary).child(format!(
                        "{} min remaining",
                        remaining.as_secs().div_ceil(60)
                    )))
                    .child(action(
                        cx,
                        "withdraw-invite",
                        "Withdraw invitation",
                        bb::Button::Default,
                        p,
                        |this, _, cx| {
                            if this.working {
                                return;
                            }
                            this.working = true;
                            this.background(cx, sharing::withdraw_invite, |this, result, cx| {
                                this.working = false;
                                match result {
                                    Ok(()) => this.invitation = None,
                                    Err(error) => this.notice = Some(error.to_string()),
                                }
                                cx.notify();
                            });
                            cx.notify();
                        },
                    ))
            }
            None => div().flex().child(action(
                cx,
                "invite",
                "Invite a guest…",
                bb::Button::Default,
                p,
                |this, window, cx| {
                    this.open_dialog(Dialog::Invite { minutes: 60 }, "", window, cx);
                },
            )),
        }
    }

    fn pairing_request(&self, pending: &PendingPairing, p: Palette, cx: &mut Context<Self>) -> Div {
        let allow = pending.clone();
        let refuse = pending.fingerprint.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(p.space_8))
            .rounded(px(p.radius_card))
            .border_1()
            .border_color(p.border_control)
            .bg(p.bg_control)
            .p(px(p.space_12))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{} wants to pair", pending.client_name)),
            )
            .child(fingerprint("Fingerprint", &pending.fingerprint, p))
            .child(
                div()
                    .flex()
                    .gap(px(p.space_8))
                    .child(action(
                        cx,
                        "allow-pending",
                        "Allow…",
                        bb::Button::Primary,
                        p,
                        move |this, window, cx| {
                            this.open_dialog(Dialog::Approve(allow.clone()), "", window, cx);
                        },
                    ))
                    .child(action(
                        cx,
                        "refuse-pending",
                        "Refuse",
                        bb::Button::Default,
                        p,
                        move |this, _, cx| {
                            let fingerprint = refuse.clone();
                            this.server_action(cx, move || sharing::refuse_pending(&fingerprint));
                        },
                    )),
            )
    }

    fn device_row(&self, device: &Device, p: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let used = machines::age(
            self.device_use
                .get(&device.fingerprint)
                .copied()
                .unwrap_or(0),
        );
        let menu_device = device.clone();
        div()
            .id(gpui::SharedString::from(device.fingerprint.clone()))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(p.space_8))
            .p(px(p.space_8))
            .rounded(px(p.radius_control))
            .bg(p.bg_control)
            .child(
                div()
                    .w(px(p.space_20 * 9.))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(device.name.clone()),
                    )
                    .child(
                        div()
                            .text_color(p.text_secondary)
                            .child(format!("Last used {used}")),
                    ),
            )
            .children(PERMISSIONS[..5].iter().map(|&(permission, label)| {
                let target = device.clone();
                let enabled = granted(device, permission);
                action(
                    cx,
                    permission,
                    label,
                    if enabled {
                        bb::Button::Primary
                    } else {
                        bb::Button::Ghost
                    },
                    p,
                    move |this, _, cx| this.change_grant(&target, permission, cx),
                )
            }))
            .child(
                icon_button("more-grants", "More permissions", "more", false, p).on_click(
                    cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                        let mut menu: Vec<_> = PERMISSIONS[5..]
                            .iter()
                            .filter(|(id, _)| *id != "curtain" || matches!(&this.sharing, Sharing::On(status) if status.curtain_available))
                            .map(|&(permission, label)| {
                                MenuItem::new(
                                    format!("device-{}:{permission}", menu_device.fingerprint),
                                    label,
                                )
                                .checked(menu_device.permissions.iter().any(|p| p == permission))
                            })
                            .collect();
                        menu.push(MenuItem::separator());
                        menu.push(
                            MenuItem::new(
                                format!("device-{}:revoke", menu_device.fingerprint),
                                "Remove device…",
                            )
                            .destructive(true),
                        );
                        this.show_menu(menu, event.position(), window, cx);
                    }),
                ),
            )
    }
}
