// SPDX-License-Identifier: GPL-3.0-only

use cosmic::{
    iced::{
        Size,
        alignment::Horizontal,
        keyboard::{Key, Modifiers},
        widget::scrollable::Viewport,
    },
    widget::{ToastId, color_picker::ColorPickerUpdate, segmented_button},
};
use smol_str::SmolStr;
use std::{path::PathBuf, sync::Arc};
use trash::TrashItem;
use viewer_canvas::CanvasMessage;
use viewer_config::AppTheme;
use viewer_tools::{
    annotate::{AnnotateColor, AnnotateTool},
    crop::CropRatio,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextMessage {
    About,
    ImageDetails,
    Settings,
}

#[derive(Debug, Clone)]
pub enum WallpaperTarget {
    All,
    Output(String),
}

/// A user's choice in the unsaved-edits prompt shown when leaving a dirty image.
#[derive(Debug, Clone, Copy)]
pub enum UnsavedChoice {
    Save,
    SaveAs,
    Discard,
    Cancel,
}

#[derive(Debug, Clone)]
pub enum ViewerMessage {
    AppTheme(AppTheme),
    SetSmoothScaling(bool),
    Copy,
    CopyToClipboard,
    CopyFilePath,
    Cut,
    HoverItem(Option<usize>),
    LaunchUrl(String),
    NavScroll(Viewport),
    Open(PathBuf),
    OpenFileDialog,
    OpenFolderDialog,
    OpenRecent(usize),
    OpenContaining,
    Paste,
    Save,
    SaveAs,
    SavedAs(PathBuf),
    SetWallpaper,
    SetWallpaperOn(PathBuf, WallpaperTarget),
    ShowNavbar(bool),
    CloseWallpaperDialog,
    WallpaperResult(Result<(), String>),
    CloseToast(ToastId),
    MoveToTrash,
    UndoTrash(ToastId, Arc<[PathBuf]>),
    UndoTrashStart(Vec<TrashItem>),
    TrashResult(Result<(), String>),
    Cancelled,
    Quit,
    CloseRequested,
    Unsaved(UnsavedChoice),
    Nav(NavMessage),
    WindowResized(cosmic::iced::window::Id, Size),
    NextAnimatedFrame,
    KeyPressed(Key, Modifiers, Option<SmolStr>),
    Image(ImageMessage),
    Context(ContextMessage),
    Canvas(CanvasMessage),
    Edit(EditMessage),
    Surface(cosmic::surface::Action<ViewerMessage>),
    WatcherEvent(crate::watcher::WatcherEvent),
    WatcherRescan,
    TextPaste(String),
}

#[derive(Debug, Clone)]
pub enum NavMessage {
    ScanComplete(PathBuf, Vec<PathBuf>, Option<PathBuf>),
    DirectoryRefreshed(Vec<PathBuf>),
    NavThumbnailShow(usize),
    NavThumbnailHide(usize),
    GridActivate(usize),
    GridFocus(usize),
    GridScroll(f32),
}

#[derive(Debug, Clone)]
pub enum ImageMessage {
    // path, width, height (handle is in cache)
    ThumbnailReady(PathBuf, u32, u32),
    ImageReady(PathBuf),
    LoadError(PathBuf),
}

#[derive(Debug, Clone)]
pub enum ViewportMessage {
    ZoomIn,
    ZoomOut,
    FitToView,
    Fullscreen,
}

#[derive(Debug, Clone)]
pub enum EditMessage {
    Annotate,
    AnnotateCancel,
    AnnotateApply,
    AnnotateTool(AnnotateTool),
    AnnotateColor(AnnotateColor),
    AnnotateStroke(usize),
    CropRatioPopupToggle,
    Crop,
    CropApply,
    CropCancel,
    CropRatio(CropRatio),
    RotateLeft,
    RotateRight,
    ShapePopupOpen,
    ShapePopupClose,
    StrokePopupToggle,
    ColorPicker(ColorPickerUpdate),
    TextBold,
    TextItalic,
    TextUnderline,
    TextFontSize(usize),
    TextFontFamily(usize),
    TextAlignment(Horizontal),
    TextStyleActivated(segmented_button::Entity),
    TextAlignActivated(segmented_button::Entity),
    TextApply,
    TextCancel,
    ToggleTextFormatMenu,
    ToggleMoveMode,
    Undo,
    Redo,
    RevertAll,
}
