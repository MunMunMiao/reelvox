//! In-window image viewer: open/close, zoom and pan, and full-resolution decode.

use super::*;

impl WorkbenchState {
    pub fn open_image_viewer(
        &mut self,
        src: String,
        title: String,
        subtitle: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.open_image_viewer_at(src, title, subtitle, None, cx);
    }

    pub(crate) fn open_image_viewer_at(
        &mut self,
        src: String,
        title: String,
        subtitle: Option<String>,
        origin: Option<AnyWindowHandle>,
        cx: &mut Context<Self>,
    ) {
        self.drain_events(cx);
        self.show_image_viewer(
            OpenImageViewerInput {
                src,
                title,
                subtitle,
                locale: Some(self.locale()),
            },
            origin,
            cx,
        );
    }

    pub fn open_image_viewer_from_shell(
        &mut self,
        input: OpenImageViewerInput,
        cx: &mut Context<Self>,
    ) {
        self.drain_events(cx);
        self.show_image_viewer(input, None, cx);
    }

    pub(super) fn show_image_viewer(
        &mut self,
        input: OpenImageViewerInput,
        origin: Option<AnyWindowHandle>,
        cx: &mut Context<Self>,
    ) {
        let OpenImageViewerInput {
            src,
            title,
            subtitle,
            locale,
        } = input;
        let cover_request = media_cover_request(&src);
        if !self.allows_modal(Modal::ImageViewer)
            || (cover_request.is_none() && inline_image_payload(&src).is_none())
        {
            return;
        }
        let src = cover_request
            .as_ref()
            .map(|(id, _)| format!("rv-media://cover/{id}"))
            .unwrap_or(src);
        let origin = origin
            .or_else(|| cx.active_window())
            .filter(|window| !crate::app::is_image_viewer_window(*window, cx))
            .or(self.viewer_origin_window)
            .or_else(|| crate::app::main_window(cx));
        self.viewer_origin_window = origin;
        let new_source = !self.image_viewer.open
            || self.image_viewer.src != src
            || self.image_viewer.cover_request != cover_request;
        self.viewer_revision = self.viewer_revision.wrapping_add(1);
        if new_source || self.viewer_decoding {
            self.viewer_image = None;
            self.viewer_decode_requested = false;
            self.viewer_decoding = false;
        }
        let locale = locale.unwrap_or_else(|| self.locale());
        self.image_viewer = ImageViewerModel::default();
        self.image_viewer.locale = Some(locale);
        self.image_viewer.open = true;
        self.image_viewer.src = src;
        self.image_viewer.cover_request = cover_request;
        self.image_viewer.title = if title.is_empty() {
            rv_i18n::t(locale, "shell.viewer.label").to_owned()
        } else {
            title
        };
        self.image_viewer.subtitle = subtitle.filter(|text| !text.is_empty());
        self.image_viewer.use_fallback = !self.native_dialogs;
        self.ensure_image_viewer_image(cx);
        cx.notify();
        self.schedule_window_reconcile(cx);
    }

    pub fn close_image_viewer(&mut self, cx: &mut Context<Self>) {
        self.drain_events(cx);
        self.hide_image_viewer(cx);
    }

    pub fn close_image_viewer_from_shell(&mut self, cx: &mut Context<Self>) {
        self.close_image_viewer(cx);
    }

    pub(super) fn hide_image_viewer(&mut self, cx: &mut Context<Self>) {
        if self.image_viewer.open {
            self.viewer_revision = self.viewer_revision.wrapping_add(1);
            self.image_viewer = ImageViewerModel::default();
            self.viewer_origin_window = None;
            self.viewer_image = None;
            self.viewer_decode_requested = false;
            self.viewer_decoding = false;
            cx.notify();
            self.schedule_window_reconcile(cx);
        }
    }

    pub(crate) fn viewer_origin_window(&self) -> Option<AnyWindowHandle> {
        self.viewer_origin_window
    }

    pub(crate) fn viewer_revision(&self) -> u64 {
        self.viewer_revision
    }

    pub fn image_viewer(&self) -> &ImageViewerModel {
        &self.image_viewer
    }

    /// Set zoom and pan together. Resetting zoom is a separate viewer action.
    ///
    /// Notifies only `viewer_transform_tick` (observed by `ImageViewerWindow`) rather than
    /// `WorkbenchState` so 60–120 Hz lightbox zoom/pan never re-renders the main workbench window.
    pub fn set_image_transform(
        &mut self,
        zoom: f32,
        pan_x: f32,
        pan_y: f32,
        cx: &mut Context<Self>,
    ) {
        let clamped = zoom.clamp(0.25, 8.0);
        if (self.image_viewer.zoom - clamped).abs() <= f32::EPSILON
            && (self.image_viewer.pan_x - pan_x).abs() <= f32::EPSILON
            && (self.image_viewer.pan_y - pan_y).abs() <= f32::EPSILON
        {
            return;
        }
        self.image_viewer.zoom = clamped;
        self.image_viewer.pan_x = pan_x;
        self.image_viewer.pan_y = pan_y;
        self.viewer_transform_tick.update(cx, |tick, cx| {
            *tick = tick.wrapping_add(1);
            cx.notify();
        });
    }

    pub fn reset_image_zoom(&mut self, cx: &mut Context<Self>) {
        self.set_image_transform(1.0, 0.0, 0.0, cx);
    }

    pub fn attach_image_viewer_window(&mut self, cx: &mut Context<Self>) {
        if !self.image_viewer.use_fallback {
            return;
        }
        self.image_viewer.use_fallback = false;
        cx.notify();
    }

    pub fn attach_image_viewer_fallback(&mut self, cx: &mut Context<Self>) {
        if self.image_viewer.open {
            self.image_viewer.use_fallback = true;
            cx.notify();
        }
    }

    pub fn image_viewer_image(&self) -> Option<Arc<RenderImage>> {
        if self.viewer_image.is_some() {
            return self.viewer_image.clone();
        }
        if let Some((track_id, hash)) = self.viewer_cover_key() {
            return self
                .covers
                .borrow()
                .get(track_id, hash.as_deref())
                .filter(|hit| hit.full_res)
                .and_then(|hit| hit.image.clone());
        }
        None
    }

    pub fn image_viewer_loading(&self) -> bool {
        self.viewer_decoding
            || (!self.viewer_decode_requested
                && self.viewer_cover_key().is_some_and(|(track_id, hash)| {
                    self.covers.borrow().is_inflight(track_id, hash.as_deref())
                }))
    }

    pub fn image_viewer_needs_decode(&self) -> bool {
        self.image_viewer.open && !self.viewer_decode_requested
    }

    fn viewer_cover_key(&self) -> Option<CoverKey> {
        self.image_viewer.cover_request.clone()
    }

    /// Resolve a versioned cover or decode a local image data URI.
    pub fn ensure_image_viewer_image(&mut self, cx: &mut Context<Self>) {
        if !self.image_viewer.open {
            return;
        }
        if let Some((track_id, requested)) = self.viewer_cover_key() {
            if let Some(hit) = self
                .covers
                .borrow()
                .get(track_id, requested.as_deref())
                .filter(|hit| hit.full_res)
                .cloned()
            {
                self.viewer_image = hit.image;
                self.viewer_decode_requested = true;
                self.viewer_decoding = false;
                return;
            }
            if self.viewer_decode_requested {
                return;
            }
            self.viewer_decode_requested = true;
            self.viewer_decoding = true;
            let revision = self.viewer_revision;
            let app = self.app.clone();
            let task = cx.background_spawn(async move {
                let decoded = read_verified_cover_bytes(&app, track_id, requested.as_deref())
                    .and_then(|bytes| decode_cover_full_and_thumb(&bytes));
                (decoded, requested)
            });
            cx.spawn(async move |this, cx| {
                let (decoded, requested) = task.await;
                let _ = this.update(cx, |state, cx| {
                    if state.viewer_revision == revision {
                        match decoded {
                            Some((full, mut thumb_entry)) => {
                                let mut covers = state.covers.borrow_mut();
                                let shared = if thumb_entry.full_res {
                                    covers
                                        .get(track_id, requested.as_deref())
                                        .filter(|existing| existing.full_res)
                                        .and_then(|existing| existing.image.as_ref())
                                        .cloned()
                                } else {
                                    None
                                };
                                let resolved = if let Some(existing) = shared {
                                    thumb_entry.image = Some(existing.clone());
                                    existing
                                } else {
                                    if let Some(hash) = requested.as_ref()
                                        && let Some(thumb_img) = thumb_entry.image.as_ref()
                                    {
                                        let shared_thumb = covers.insert_thumb(
                                            hash.clone(),
                                            CachedThumb {
                                                image: Arc::clone(thumb_img),
                                                full_res: thumb_entry.full_res,
                                            },
                                        );
                                        thumb_entry.image = Some(shared_thumb.image);
                                    }
                                    if covers.get(track_id, requested.as_deref()).is_none() {
                                        covers.insert(track_id, requested, thumb_entry);
                                    }
                                    full
                                };
                                drop(covers);
                                state.viewer_image = Some(resolved);
                            }
                            None => {
                                state.viewer_image = None;
                                if let Some((tid, hash)) = state.viewer_cover_key() {
                                    let mut covers = state.covers.borrow_mut();
                                    if covers.get(tid, hash.as_deref()).is_none() {
                                        covers.insert(
                                            tid,
                                            hash,
                                            CachedCover {
                                                image: None,
                                                full_res: true,
                                            },
                                        );
                                    }
                                }
                            }
                        }
                        state.viewer_decoding = false;
                        cx.notify();
                    }
                });
            })
            .detach();
            return;
        }
        if self.viewer_decode_requested {
            return;
        }
        self.viewer_decode_requested = true;
        self.viewer_decoding = true;
        let revision = self.viewer_revision;
        let src = self.image_viewer.src.clone();
        let task = cx.background_spawn(async move { decode_inline_image(&src) });
        cx.spawn(async move |this, cx| {
            let image = task.await;
            let _ = this.update(cx, |state, cx| {
                if state.viewer_revision == revision {
                    state.viewer_image = image;
                    state.viewer_decoding = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
