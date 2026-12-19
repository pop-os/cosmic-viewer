// SPDX-License-Identifier: GPL-3.0-only

use super::ViewerCanvas;
use crate::{
    CanvasImage, CanvasMessage,
    state::{Interaction, ToolKind},
};
use cosmic::{
    Element, Theme,
    iced::advanced::{
        Clipboard, Layout, Renderer as CoreRenderer, Shell,
        layout::Node,
        widget::{Tree, tree},
    },
    iced::{
        Event, Length, Limits, Point, Rectangle, Renderer, Size, Vector,
        advanced::renderer as iced_renderer,
        mouse::{self, Button, Cursor, Event as MouseEvent},
        overlay,
    },
    widget::{self, Operation, Widget, canvas::Cache, image::Handle},
};
use image::{DynamicImage, RgbaImage, imageops};
use std::cell::Cell;
use viewer_tools::{
    ToolOperation,
    crop::{CropSelection, DragHandle},
    rotate::{RotateDirection, RotateOperation},
};

const MAX_TEX: u32 = 2048;

// Display texture, downscaled to MAX_TEX. The source image is left full-res.
fn display_handle(image: &DynamicImage) -> Handle {
    let rgba = if image.width() > MAX_TEX || image.height() > MAX_TEX {
        image
            .resize(MAX_TEX, MAX_TEX, image::imageops::FilterType::Triangle)
            .to_rgba8()
    } else {
        image.to_rgba8()
    };
    let (width, height) = rgba.dimensions();
    Handle::from_rgba(width, height, rgba.into_raw())
}

fn rotate_frame(frame: &Handle, turns: u32) -> Handle {
    if let Handle::Rgba {
        width,
        height,
        pixels,
        ..
    } = frame
        && turns > 0
        && let Some(image) = RgbaImage::from_raw(*width, *height, pixels.to_vec())
    {
        let image = match turns {
            1 => imageops::rotate90(&image),
            2 => imageops::rotate180(&image),
            _ => imageops::rotate270(&image),
        };
        Handle::from_rgba(image.width(), image.height(), image.into_raw())
    } else {
        frame.clone()
    }
}

/// Orchestrator that owns the canvas state, edit operations, and undo/redo history.
pub struct ViewportManager {
    image: Option<CanvasImage>,
    animation: Option<CanvasImage>,
    frame_index: usize,
    cache: Cache,
    dirty: Cell<bool>,
    working_image: Option<DynamicImage>,
    zoom: f32,
    pan: Vector,
    active_tool: Option<ToolKind>,
    pub select_target: Option<usize>,
    pub move_mode: bool,
    pub tool_dragging: bool,
    /// Committed operations (undo stack)
    operations: Vec<Box<dyn ToolOperation>>,
    redo_stack: Vec<Box<dyn ToolOperation>>,
    // Live preview for the active tool
    active_preview: Option<Box<dyn ToolOperation>>,
    last_bounds: Cell<Rectangle>,
}

impl Default for ViewportManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ViewportManager {
    #[must_use]
    pub fn new() -> Self {
        Self {
            image: None,
            animation: None,
            frame_index: 0,
            cache: Cache::new(),
            dirty: Cell::new(false),
            working_image: None,
            zoom: 1.0,
            pan: Vector::ZERO,
            active_tool: None,
            tool_dragging: false,
            operations: Vec::new(),
            redo_stack: Vec::new(),
            active_preview: None,
            last_bounds: Cell::new(Rectangle::new(Point::new(0.0, 0.0), Size::ZERO)),
            select_target: None,
            move_mode: false,
        }
    }

    pub const fn last_bounds(&self) -> &Cell<Rectangle> {
        &self.last_bounds
    }

    pub fn operations(&self) -> &Vec<Box<dyn ToolOperation>> {
        &self.operations
    }

    #[must_use]
    pub fn quarter_turns(&self) -> u32 {
        self.operations
            .iter()
            .filter_map(|op| op.as_any().downcast_ref::<RotateOperation>())
            .fold(0, |turns, rotate| match rotate.direction {
                RotateDirection::Left => (turns + 3) % 4,
                RotateDirection::Right => (turns + 1) % 4,
            })
    }

    pub fn operations_mut(&mut self) -> &mut Vec<Box<dyn ToolOperation>> {
        &mut self.operations
    }    pub fn frame_index(&self) -> usize {
        self.frame_index
    }

    pub fn increment_frame_index(&mut self) {
        let num_frames = self.image.as_ref().map_or(1, |image| image.frames.len());
        self.frame_index = (self.frame_index + 1) % num_frames;
    }

    pub fn set_image(
        &mut self,
        image: Option<CanvasImage>,
        base: Option<DynamicImage>,
        fit_to_window: bool,
    ) {
        let image = match (image, base.as_ref()) {
            (Some(mut img), Some(base)) => {
                img.width = base.width();
                img.height = base.height();
                Some(img)
            }
            (img, _) => img,
        };
        self.zoom = if fit_to_window {
            self.fit_zoom(image.as_ref())
        } else {
            1.0
        };
        self.animation = image
            .as_ref()
            .filter(|image| image.frames.len() > 1)
            .cloned();
        self.image = image;
        self.frame_index = 0;
        self.working_image = base;
        self.pan = Vector::ZERO;
        self.active_preview = None;
        self.active_tool = None;
        self.cache.clear();
        self.dirty.set(true);
    }

    pub const fn image(&self) -> Option<&CanvasImage> {
        self.image.as_ref()
    }

    pub fn rebuild_image(&mut self, original: &DynamicImage) {
        let mut working = original.clone();
        for op in &self.operations {
            op.apply(&mut working);
        }

        let (width, height) = (working.width(), working.height());
        let handle = vec![display_handle(&working)];
        self.image = Some(CanvasImage {
            frames: handle,
            frame_delays: vec![],
            width,
            height,
        });
        self.zoom = 1.0;
        self.pan = Vector::ZERO;

        self.operations.clear();
        self.redo_stack.clear();
        self.working_image = Some(working);
    }

    pub fn rebuild_display(&mut self) {
        if let Some(ref working) = self.working_image {
            let (width, height) = (working.width(), working.height());
            let turns = self.quarter_turns();
            let (frames, frame_delays) = self.animation.as_ref().map_or_else(
                || (vec![display_handle(working)], vec![]),
                |animation| {
                    (
                        animation
                            .frames
                            .iter()
                            .map(|frame| rotate_frame(frame, turns))
                            .collect(),
                        animation.frame_delays.clone(),
                    )
                },
            );
            self.image = Some(CanvasImage {
                frames,
                frame_delays,
                width,
                height,
            });
        }
    }

    pub const fn working_image(&self) -> Option<&DynamicImage> {
        self.working_image.as_ref()
    }

    pub const fn working_image_mut(&mut self) -> Option<&mut DynamicImage> {
        self.working_image.as_mut()
    }

    pub const fn zoom(&self) -> f32 {
        self.zoom
    }

    /// Minimum zoom so the image fills the given frame size in both dimensions.
    // reason: image dimensions are pixel counts used for rendering geometry; f32 precision is ample.
    #[allow(clippy::cast_precision_loss)]
    pub fn fill_zoom(&self, frame_size: Size) -> f32 {
        self.image.as_ref().map_or(1.0, |image| {
            let bounds = self.last_bounds.get();
            let fit_scale = super::fit_scale(
                bounds.width,
                bounds.height,
                image.width as f32,
                image.height as f32,
            );
            let zx = frame_size.width / (image.width as f32 * fit_scale);
            let zy = frame_size.height / (image.height as f32 * fit_scale);
            zx.max(zy).max(1.0)
        })
    }

    pub fn fit_zoom(&self, image: Option<&CanvasImage>) -> f32 {
        let Rectangle { width, height, .. } = self.last_bounds().get();
        if width > 0.0
            && height > 0.0
            && let Some(image) = image.or_else(|| self.image())
        {
            #[allow(clippy::cast_precision_loss)]
            super::fit_zoom(width, height, image.width as f32, image.height as f32)
        } else {
            1.0
        }
    }

    pub const fn set_zoom(&mut self, zoom: f32) {
        self.zoom = zoom;
    }

    // reason: image dimensions are pixel counts used for rendering geometry; f32 precision is ample.
    #[allow(clippy::cast_precision_loss)]
    pub fn actual_percent(&self, viewport_size: Size) -> f32 {
        let Some(img) = self.image.as_ref() else {
            return 100.0;
        };

        let fit_scale = super::fit_scale(
            viewport_size.width,
            viewport_size.height,
            img.width as f32,
            img.height as f32,
        );

        self.zoom * fit_scale * 100.0
    }

    // reason: image dimensions are pixel counts used for rendering geometry; f32 precision is ample.
    #[allow(clippy::cast_precision_loss)]
    pub fn set_actual_percent(&mut self, percent: f32, viewport_size: Size) {
        let Some(img) = self.image.as_ref() else {
            return;
        };

        let fit_scale = super::fit_scale(
            viewport_size.width,
            viewport_size.height,
            img.width as f32,
            img.height as f32,
        );

        if fit_scale > 0.0 {
            self.zoom = percent / (fit_scale * 100.0);
        }
    }

    pub fn zoom_to_actual_size(&mut self, viewport_size: Size) {
        self.set_actual_percent(100.0, viewport_size);
        self.pan = Vector::ZERO;
    }

    pub const fn pan(&self) -> Vector {
        self.pan
    }

    pub const fn set_pan(&mut self, pan: Vector) {
        self.pan = pan;
    }

    pub const fn active_tool(&self) -> Option<ToolKind> {
        self.active_tool
    }

    pub const fn set_active_tool(&mut self, tool: Option<ToolKind>) {
        self.active_tool = tool;
    }

    /// Commit an operation directly to the undo stack.
    // Clears redo stack.
    pub fn commit(&mut self, op: Box<dyn ToolOperation>) {
        self.operations.push(op);
        self.redo_stack.clear();
    }

    /// Commit the active preview via its own `commit()` method.
    /// Returns true if a commit was made.
    pub fn apply_tool_continue_edit(&mut self) -> bool {
        if let Some(ref preview) = self.active_preview
            && let Some(committed) = preview.commit()
        {
            self.operations.push(committed);
            self.redo_stack.clear();
            return true;
        }

        false
    }

    /// Commit the active preview via its own `commit()` method.
    /// Returns true if a commit was made.
    pub fn apply_tool(&mut self) -> bool {
        if let Some(ref preview) = self.active_preview
            && let Some(committed) = preview.commit()
        {
            self.operations.push(committed);
            self.redo_stack.clear();
            self.active_preview = None;
            self.active_tool = None;
            self.tool_dragging = false;
            return true;
        }

        false
    }

    /// Cancel the active tool. Clears the preview without committing.
    pub fn cancel_tool(&mut self) {
        self.active_preview = None;
        self.active_tool = None;
        self.tool_dragging = false;
    }

    /// Mutable access to the active preview for tool specific config.
    pub fn preview_mut(&mut self) -> Option<&mut (dyn ToolOperation + 'static)> {
        self.active_preview.as_deref_mut()
    }

    /// Undo the last committed operation.
    pub fn undo(&mut self) -> Option<&dyn ToolOperation> {
        if let Some(op) = self.operations.pop() {
            self.redo_stack.push(op);
            self.redo_stack.last().map(std::convert::AsRef::as_ref)
        } else {
            None
        }
    }

    /// Redo the last undone operation.
    pub fn redo(&mut self) -> Option<&dyn ToolOperation> {
        if let Some(op) = self.redo_stack.pop() {
            self.operations.push(op);
            self.operations.last().map(std::convert::AsRef::as_ref)
        } else {
            None
        }
    }

    /// Clear all operations and redo history.
    pub fn revert_all(&mut self) {
        self.operations.clear();
        self.redo_stack.clear();
        self.active_preview = None;
        self.working_image = None;
    }

    /// Set the active tool's live preview; not committed to undo stack.
    pub fn set_preview(&mut self, preview: Option<Box<dyn ToolOperation>>) {
        self.active_preview = preview;
    }

    pub fn preview_ref(&self) -> Option<&(dyn ToolOperation + 'static)> {
        self.active_preview.as_deref()
    }

    /// Convert a screen space point to image coordinates.
    // reason: image dimensions are pixel counts used for rendering geometry; f32 precision is ample.
    #[allow(clippy::cast_precision_loss)]
    pub fn screen_to_image(&self, point: Point, bounds: Rectangle) -> Option<Point> {
        let image = self.image.as_ref()?;
        let fit_scale = if self.active_tool == Some(ToolKind::Crop) {
            super::fit_scale_uncapped(
                bounds.width,
                bounds.height,
                image.width as f32,
                image.height as f32,
            )
        } else {
            super::fit_scale(
                bounds.width,
                bounds.height,
                image.width as f32,
                image.height as f32,
            )
        };
        let effective_scale = self.zoom * fit_scale;
        let center_x = bounds.width / 2.0;
        let center_y = bounds.height / 2.0;
        let img_x = (point.x - center_x - self.pan.x) / effective_scale + image.width as f32 / 2.0;
        let img_y = (point.y - center_y - self.pan.y) / effective_scale + image.height as f32 / 2.0;

        if img_x >= 0.0
            && img_y >= 0.0
            && img_x <= image.width as f32
            && img_y <= image.height as f32
        {
            Some(Point::new(img_x, img_y))
        } else {
            None
        }
    }

    // For ToolDrag - clamp to image bounds so strokes end at the edge
    // reason: image dimensions are pixel counts used for rendering geometry; f32 precision is ample.
    #[allow(clippy::cast_precision_loss)]
    pub fn screen_to_image_clamped(&self, point: Point, bounds: Rectangle) -> Option<Point> {
        let image = self.image.as_ref()?;
        let fit_scale = super::fit_scale(
            bounds.width,
            bounds.height,
            image.width as f32,
            image.height as f32,
        );
        let effective_scale = self.zoom * fit_scale;
        let center_x = bounds.width / 2.0;
        let center_y = bounds.height / 2.0;
        let img_x = (point.x - center_x - self.pan.x) / effective_scale + image.width as f32 / 2.0;
        let img_y = (point.y - center_y - self.pan.y) / effective_scale + image.height as f32 / 2.0;

        Some(Point::new(
            img_x.clamp(0.0, image.width as f32),
            img_y.clamp(0.0, image.height as f32),
        ))
    }

    // reason: image dimensions are pixel counts used for rendering geometry; f32 precision is ample.
    #[allow(clippy::cast_precision_loss)]
    pub fn screen_to_image_fit(&self, point: Point, bounds: Rectangle) -> Option<Point> {
        let image = self.image.as_ref()?;
        let fit_scale = if self.active_tool == Some(ToolKind::Crop) {
            super::fit_scale_uncapped(
                bounds.width,
                bounds.height,
                image.width as f32,
                image.height as f32,
            )
        } else {
            super::fit_scale(
                bounds.width,
                bounds.height,
                image.width as f32,
                image.height as f32,
            )
        };

        let center_x = bounds.width / 2.0;
        let center_y = bounds.height / 2.0;
        let img_x = (point.x - center_x) / fit_scale + image.width as f32 / 2.0;
        let img_y = (point.y - center_y) / fit_scale + image.height as f32 / 2.0;

        Some(Point::new(img_x, img_y))
    }

    /// Fit-space mapping WITHOUT clamping. Used to hit-test crop handles that sit flush
    /// against the image edge, where a grab can legitimately land just outside the image;
    /// the handle's own grab radius bounds how far past the edge still counts as a hit.
    // reason: image dimensions are pixel counts used for rendering geometry; f32 precision is ample.
    #[allow(clippy::cast_precision_loss)]
    pub fn screen_to_image_fit_unclamped(&self, point: Point, bounds: Rectangle) -> Option<Point> {
        let image = self.image.as_ref()?;
        let fit_scale = if self.active_tool == Some(ToolKind::Crop) {
            super::fit_scale_uncapped(
                bounds.width,
                bounds.height,
                image.width as f32,
                image.height as f32,
            )
        } else {
            super::fit_scale(
                bounds.width,
                bounds.height,
                image.width as f32,
                image.height as f32,
            )
        };
        let center_x = bounds.width / 2.0;
        let center_y = bounds.height / 2.0;
        Some(Point::new(
            (point.x - center_x) / fit_scale + image.width as f32 / 2.0,
            (point.y - center_y) / fit_scale + image.height as f32 / 2.0,
        ))
    }

    /// Get the image dimensions as a Size.
    // reason: image dimensions are pixel counts used for rendering geometry; f32 precision is ample.
    #[allow(clippy::cast_precision_loss)]
    pub fn image_size(&self) -> Option<Size> {
        self.image
            .as_ref()
            .map(|img| Size::new(img.width as f32, img.height as f32))
    }

    pub fn can_undo(&self) -> bool {
        !self.operations.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub const fn tool_dragging(&self) -> bool {
        self.tool_dragging
    }

    /// Build the element for use in `view()`
    pub fn element(&self) -> Element<'_, CanvasMessage> {
        Element::new(Viewport { manager: self })
    }
}

/// Private widget returned by `ViewportManager::element()`
/// Builds the canvas internally and wraps it with GPU clipping.
struct Viewport<'a> {
    manager: &'a ViewportManager,
}

impl Viewport<'_> {
    /// Image only canvas (no tool overlays).
    fn canvas_element(&self) -> Element<'_, CanvasMessage> {
        let mgr = self.manager;
        let canvas = ViewerCanvas {
            image: mgr.image.as_ref(),
            frame_index: mgr.frame_index,
            cache: &mgr.cache,
            zoom: mgr.zoom,
            pan: mgr.pan,
            active_tool: mgr.active_tool,
            operations: &[],
            preview: None,
            overlay_only: false,
            select_target: None,
        };

        widget::canvas(canvas)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    /// Overlay only canvas (tool overlays, no image).
    /// When crop is active, the crop preview is excluded here and drawn separately.
    fn overlay_element(&self) -> Element<'_, CanvasMessage> {
        let mgr = self.manager;
        let is_crop = mgr.active_tool == Some(ToolKind::Crop);
        let canvas = ViewerCanvas {
            image: mgr.image.as_ref(),
            frame_index: mgr.frame_index,
            cache: &mgr.cache,
            zoom: mgr.zoom,
            pan: mgr.pan,
            active_tool: mgr.active_tool,
            operations: &mgr.operations,
            preview: if is_crop {
                None
            } else {
                mgr.active_preview.as_deref()
            },
            overlay_only: true,
            select_target: self.manager.select_target,
        };

        widget::canvas(canvas)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn crop_overlay_element(&self) -> Element<'_, CanvasMessage> {
        let mgr = self.manager;
        let canvas = ViewerCanvas {
            image: mgr.image.as_ref(),
            frame_index: mgr.frame_index,
            cache: &mgr.cache,
            zoom: 1.0,
            pan: Vector::ZERO,
            active_tool: mgr.active_tool,
            operations: &[],
            preview: mgr.active_preview.as_deref(),
            overlay_only: true,
            select_target: None,
        };

        widget::canvas(canvas)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    /// Crop interaction: pan on interior clicks, fit-to-view coords for handles.
    /// Returns true when the event was captured and base-canvas handling should be skipped.
    fn handle_crop_event(
        &self,
        event: &Event,
        bounds: Rectangle,
        cursor: Cursor,
        interaction: &mut Interaction,
        shell: &mut Shell<'_, CanvasMessage>,
    ) -> bool {
        let mgr = self.manager;
        if matches!(
            event,
            Event::Mouse(
                MouseEvent::CursorEntered
                    | MouseEvent::CursorLeft
                    | MouseEvent::ButtonReleased(Button::Left)
            )
        ) && mgr.tool_dragging
        {
            shell.publish(CanvasMessage::ToolEnd);
            shell.capture_event();
            return true;
        }

        let Some(position) = cursor.position_in(bounds).or_else(|| {
            if mgr.tool_dragging {
                let mut pos = cursor.position().unwrap_or_default();
                pos.x = pos.x - bounds.x;
                pos.y = pos.y - bounds.y;
                return Some(pos);
            }
            None
        }) else {
            return false;
        };

        let Event::Mouse(mouse_event) = event else {
            return false;
        };

        match mouse_event {
            MouseEvent::CursorEntered => {}

            MouseEvent::ButtonPressed(Button::Left) => {
                let crop = mgr
                    .active_preview
                    .as_deref()
                    .and_then(|preview| preview.as_any().downcast_ref::<CropSelection>());

                // Grab a handle first, hit-tested in unclamped fit space so a handle laid
                // flush against the image edge stays grabbable when the press lands just
                // outside the image (the strict over-image gate below would reject it).
                if let Some(crop) = crop
                    && let Some(hit_pt) = mgr.screen_to_image_fit_unclamped(position, bounds)
                    && crop.hit_test(hit_pt) != DragHandle::None
                    && let Some(pt) = mgr.screen_to_image_fit(position, bounds)
                {
                    shell.publish(CanvasMessage::ToolStart(pt));
                    shell.capture_event();
                    return true;
                }

                if mgr.screen_to_image(position, bounds).is_some()
                    && let Some(pt) = mgr.screen_to_image_fit(position, bounds)
                {
                    // Interior press (not on a handle) pans the image behind the frame.
                    if let Some(crop) = crop
                        && crop.hit_test(pt) == DragHandle::None
                        && crop.region().contains(pt)
                    {
                        *interaction = Interaction::Panning {
                            start: position,
                            start_pan: mgr.pan,
                        };
                        shell.capture_event();
                        return true;
                    }

                    shell.publish(CanvasMessage::ToolStart(pt));
                    shell.capture_event();
                    return true;
                }

                // Press outside the image, the dead area, dismisses the popover
                shell.publish(CanvasMessage::ContextMenu(None));
                shell.capture_event();
                return true;
            }
            MouseEvent::CursorMoved { .. } => {
                if mgr.tool_dragging
                    && let Some(pt) = mgr.screen_to_image_fit(position, bounds)
                {
                    shell.publish(CanvasMessage::ToolDrag(pt));
                    shell.capture_event();
                    return true;
                }
            }
            MouseEvent::ButtonReleased(Button::Left) if mgr.tool_dragging => {
                shell.publish(CanvasMessage::ToolEnd);
                shell.capture_event();
                return true;
            }
            _ => {}
        }

        false
    }

    /// Non-crop tool interaction (clamped image-space coords).
    /// Returns true when the event was captured and base-canvas handling should be skipped.
    fn handle_tool_event(
        &self,
        event: &Event,
        bounds: Rectangle,
        cursor: Cursor,
        shell: &mut Shell<'_, CanvasMessage>,
    ) -> bool {
        let mgr = self.manager;

        if matches!(
            event,
            Event::Mouse(MouseEvent::CursorLeft | MouseEvent::ButtonReleased(Button::Left))
        ) && mgr.tool_dragging
        {
            shell.publish(CanvasMessage::ToolEnd);
            shell.capture_event();
            return true;
        }
        let (Event::Mouse(mouse_event), Some(position)) = (event, cursor.position_in(bounds))
        else {
            return false;
        };

        match mouse_event {
            MouseEvent::ButtonPressed(Button::Left) => {
                if let Some(pt) = mgr.screen_to_image(position, bounds) {
                    shell.publish(CanvasMessage::ToolStart(pt));
                    shell.capture_event();
                    return true;
                }
            }
            MouseEvent::CursorMoved { .. } => {
                if mgr.tool_dragging
                    && let Some(pt) = mgr.screen_to_image_clamped(position, bounds)
                {
                    shell.publish(CanvasMessage::ToolDrag(pt));
                    shell.capture_event();
                    return true;
                }
            }
            MouseEvent::ButtonReleased(Button::Left) if mgr.tool_dragging => {
                shell.publish(CanvasMessage::ToolEnd);
                shell.capture_event();
                return true;
            }
            _ => {}
        }

        false
    }
}

impl Widget<CanvasMessage, Theme, Renderer> for Viewport<'_> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &Limits) -> Node {
        let mut element = self.canvas_element();
        let child = element
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits);
        let size = child.size();
        Node::with_children(size, vec![child])
    }

    fn tag(&self) -> tree::Tag {
        self.canvas_element().as_widget().tag()
    }

    fn state(&self) -> tree::State {
        self.canvas_element().as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(self.canvas_element())]
    }

    fn diff(&mut self, tree: &mut Tree) {
        if self.manager.dirty.get() {
            self.manager.dirty.set(false);

            if let Some(child) = tree.children.first_mut() {
                *child = Tree::new(self.canvas_element());
            }
        } else {
            let element = self.canvas_element();
            tree.diff_children(&mut [element]);
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &iced_renderer::Style,
        layout: Layout<'_>,
        cursor: Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        self.manager.last_bounds.set(bounds);

        // TODO draw the active selection box if move tool is selected and something is selected

        // Layer 1: Image
        renderer.with_layer(bounds, |renderer| {
            let element = self.canvas_element();
            element.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                style,
                layout
                    .children()
                    .next()
                    .expect("layout() always builds one child node"),
                cursor,
                viewport,
            );
        });

        // Layer 2: Tool overlays (operations + non-crop preview)
        let is_crop = self.manager.active_tool == Some(ToolKind::Crop);
        if !self.manager.operations.is_empty()
            || (self.manager.active_preview.is_some() && !is_crop)
        {
            renderer.with_layer(bounds, |renderer| {
                let overlay = self.overlay_element();
                overlay.as_widget().draw(
                    &tree.children[0],
                    renderer,
                    theme,
                    style,
                    layout
                        .children()
                        .next()
                        .expect("layout() always builds one child node"),
                    cursor,
                    viewport,
                );
            });
        }

        // Layer 3: Crop preview in screen space
        if is_crop && self.manager.active_preview.is_some() {
            renderer.with_layer(bounds, |renderer| {
                let crop_overlay = self.crop_overlay_element();
                crop_overlay.as_widget().draw(
                    &tree.children[0],
                    renderer,
                    theme,
                    style,
                    layout
                        .children()
                        .next()
                        .expect("layout() always builds one child node"),
                    cursor,
                    viewport,
                );
            });
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, CanvasMessage>,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        self.manager.last_bounds.set(bounds);

        let is_crop = self.manager.active_tool == Some(ToolKind::Crop);

        if is_crop {
            let interaction = tree.children[0].state.downcast_mut::<Interaction>();
            if self.handle_crop_event(event, bounds, cursor, interaction, shell) {
                return;
            }
        } else if self.manager.active_tool.is_some()
            && self.handle_tool_event(event, bounds, cursor, shell)
        {
            return;
        }

        // Fall through to base canvas for zoom, context menu, etc.
        let mut element = self.canvas_element();
        element.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout
                .children()
                .next()
                .expect("layout() always builds one child node"),
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let bounds = layout.bounds();

        if self.manager.active_tool.is_some() {
            // An in-progress pan behind the crop frame is the closed-hand cursor.
            if matches!(
                tree.children[0].state.downcast_ref::<Interaction>(),
                Interaction::Panning { .. }
            ) {
                return mouse::Interaction::Grabbing;
            } else if self.manager.move_mode {
                return mouse::Interaction::default();
            }
            if let Some(position) = cursor.position_in(bounds) {
                // The crop frame lives in fit space; hit-test the cursor there so the
                // grab/handle zones line up when the image is zoomed or panned.
                let img_point = if self.manager.active_tool == Some(ToolKind::Crop) {
                    self.manager.screen_to_image_fit(position, bounds)
                } else {
                    self.manager.screen_to_image(position, bounds)
                };
                if let Some(img_point) = img_point {
                    if let Some(preview) = self.manager.active_preview.as_deref() {
                        return preview.cursor_at(img_point);
                    }
                    return mouse::Interaction::Crosshair;
                }
            }

            // Cursor is in the viewport but not over the image
            return mouse::Interaction::default();
        }

        // Delegate to base canvas for non-tool cursors
        let element = self.canvas_element();
        element.as_widget().mouse_interaction(
            &tree.children[0],
            layout
                .children()
                .next()
                .expect("layout() always builds one child node"),
            cursor,
            viewport,
            renderer,
        )
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        let mut element = self.canvas_element();
        element.as_widget_mut().operate(
            &mut tree.children[0],
            layout
                .children()
                .next()
                .expect("layout() always builds one child node"),
            renderer,
            operation,
        );
    }

    fn overlay<'b>(
        &'b mut self,
        _tree: &'b mut Tree,
        _layout: Layout<'_>,
        _renderer: &Renderer,
        _viewport: &Rectangle,
        _translation: Vector,
    ) -> Option<overlay::Element<'b, CanvasMessage, Theme, Renderer>> {
        None
    }
}

impl<'a> From<Viewport<'a>> for Element<'a, CanvasMessage> {
    fn from(widget: Viewport<'a>) -> Self {
        Element::new(widget)
    }
}
