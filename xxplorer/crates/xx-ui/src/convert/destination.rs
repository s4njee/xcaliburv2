//! Read-only, cancellable destination preflight for the Convert sheet.
use std::path::PathBuf;
use std::time::Duration;

use gpui::{AppContext, Context, PathPromptOptions};
use mkit::text_field::InputChanged;
use xx_convert::{Job, NamePlanRequest, Output};
use xx_ops::JobControl;

use super::Convert;

#[derive(Default)]
pub(super) struct Destination {
    picked_folder: Option<PathBuf>,
    plan: Option<Check>,
}

struct Check {
    request: NamePlanRequest,
    control: JobControl,
    result: Option<anyhow::Result<Vec<PathBuf>>>,
}

impl Drop for Check {
    fn drop(&mut self) {
        self.control.cancel();
    }
}

impl Convert {
    pub(super) fn invalidate_name_plan(&mut self) {
        self.destination.plan = None;
    }

    pub(super) fn configure_destination(&mut self, settings: &Output, cx: &mut Context<Self>) {
        self.destination.picked_folder.clone_from(&settings.folder);
        let display = settings
            .folder
            .as_ref()
            .map(|path| path.to_string_lossy())
            .unwrap_or_default();
        self.text("Folder", &display, cx);
        let field = self.fields.texts["Folder"].clone();
        self.fields
            .subscriptions
            .push(cx.subscribe(&field, |this, _, _: &InputChanged, cx| {
                this.destination.picked_folder = None;
                cx.notify();
            }));
    }

    pub(super) fn choose_destination_folder(&mut self, cx: &mut Context<Self>) {
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose the Convert destination".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = pick.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| {
                    this.fields.texts["Folder"].update(cx, |field, cx| {
                        field.set_value(path.to_string_lossy().into_owned(), cx);
                    });
                    this.destination.picked_folder = Some(path);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn destination_folder(&self, typed: &str) -> PathBuf {
        self.destination
            .picked_folder
            .clone()
            .unwrap_or_else(|| PathBuf::from(typed.trim()))
    }

    pub(super) fn names_ready(&self, job: &Job) -> bool {
        job.name_plan_request().is_ok_and(|request| {
            self.destination.plan.as_ref().is_some_and(|check| {
                check.request == request && matches!(check.result, Some(Ok(_)))
            })
        })
    }

    /// `Ok(None)` means that the current plan is still being checked.
    pub(super) fn name_feedback(
        &self,
        request: &anyhow::Result<NamePlanRequest>,
    ) -> Result<Option<String>, String> {
        let request = request.as_ref().map_err(|err| format!("{err:#}"))?;
        let Some(result) = self
            .destination
            .plan
            .as_ref()
            .filter(|check| &check.request == request)
            .and_then(|check| check.result.as_ref())
        else {
            return Ok(None);
        };
        let paths = result.as_ref().map_err(|err| format!("{err:#}"))?;
        Ok(paths
            .get(self.current)
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned()))
    }

    pub(super) fn sync_name_plan(
        &mut self,
        request: Option<&NamePlanRequest>,
        cx: &mut Context<Self>,
    ) {
        let Some((tools, request)) = self.tools.zip(request) else {
            self.destination.plan = None;
            return;
        };
        if self
            .destination
            .plan
            .as_ref()
            .is_some_and(|check| &check.request == request)
        {
            return;
        }
        let paths = self
            .sources
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();
        let control = JobControl::default();
        self.destination.plan = Some(Check {
            request: request.clone(),
            control: control.clone(),
            result: None,
        });
        let request = request.clone();
        let executor = cx.background_executor().clone();
        let worker_control = control.clone();
        let task = cx.background_spawn(async move {
            executor.timer(Duration::from_millis(180)).await;
            worker_control.check()?;
            xx_convert::preview_names(tools, &request, &paths, &worker_control)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if !control.is_cancelled()
                    && let Some(check) = &mut this.destination.plan
                {
                    check.result = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
