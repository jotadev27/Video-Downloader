from __future__ import annotations

from collections.abc import Callable
from pathlib import Path
from urllib.parse import urlsplit

from PySide6.QtCore import QEvent, Qt, QThreadPool, QTimer, QUrl
from PySide6.QtGui import QDesktopServices, QGuiApplication, QIcon, QImage
from PySide6.QtWidgets import (
    QComboBox,
    QFrame,
    QHBoxLayout,
    QLabel,
    QLineEdit,
    QMainWindow,
    QMessageBox,
    QProgressBar,
    QPushButton,
    QScrollArea,
    QStackedWidget,
    QVBoxLayout,
    QWidget,
)

from video_downloader.application.ports import SettingsStore
from video_downloader.application.use_cases import DownloadVideo, InspectVideo
from video_downloader.domain.errors import AppError, ErrorCode
from video_downloader.domain.models import (
    DownloadProgress,
    DownloadResult,
    ProgressState,
    VideoInfo,
    format_bytes,
    format_duration,
    validate_public_url,
)
from video_downloader.infrastructure.thumbnail import frame_from_file, load_thumbnail
from video_downloader.presentation.icons import icon_pixmap, set_action_icon
from video_downloader.presentation.progress_view import ProgressPresenter
from video_downloader.presentation.settings_dialog import SettingsDialog
from video_downloader.presentation.text_safety import sanitize_display_text
from video_downloader.presentation.widgets import Banner, ElidedLabel, Preview, Stat
from video_downloader.presentation.workers import DownloadWorker, TaskWorker

ERROR_TITLES = {
    ErrorCode.INVALID_LINK: "Invalid link",
    ErrorCode.NOT_FOUND: "Video not found",
    ErrorCode.VERIFICATION_REQUIRED: "Source verification required",
    ErrorCode.ACCESS_REQUIRED: "Access required",
    ErrorCode.DRM_PROTECTED: "Protected video",
    ErrorCode.FORMAT_UNAVAILABLE: "Quality unavailable",
    ErrorCode.NETWORK: "Connection failed",
    ErrorCode.STORAGE: "Could not save file",
    ErrorCode.ENGINE: "Download failed",
    ErrorCode.SITE_BLOCKED: "Known malicious site blocked",
    ErrorCode.PROTECTION_UNAVAILABLE: "Site protection unavailable",
}
COLUMN_WIDTH = 760
IDLE_HINT = "Works with direct video files, streams and most pages that have a video player."
# Real elapsed waits, so the user knows a slow page has not frozen the app.
INSPECTION_STAGES = (
    (0, "Checking the link…"),
    (3000, "Opening the page to find the main video…"),
    (12000, "Still looking. Some pages start their player slowly…"),
)


class MainWindow(QMainWindow):
    def __init__(
        self,
        inspect_video: InspectVideo,
        download_video: DownloadVideo,
        settings: SettingsStore,
        icon_path: Path,
        protection_status: Callable[[], str] | None = None,
        preload: Callable[[], object] | None = None,
    ) -> None:
        super().__init__()
        self._inspect_video = inspect_video
        self._download_video = download_video
        self._settings = settings
        self._protection_status = protection_status
        self._preload = preload
        self._stage_timers: list[QTimer] = []
        self._thread_pool = QThreadPool.globalInstance()
        self._video: VideoInfo | None = None
        self._inspected_url: str | None = None
        self._download_worker: DownloadWorker | None = None
        self._inspect_worker: TaskWorker | None = None
        self._thumbnail_workers: list[TaskWorker] = []
        self._last_result: DownloadResult | None = None
        self._busy = False
        self._thumbnail_generation = 0
        self._thumbnail: QImage | None = None
        self._progress_view = ProgressPresenter()
        self._retry_request: tuple[str, str, int] | None = None
        self._reset_after_download = False

        self.setWindowTitle("VideoDownloader")
        self.setWindowIcon(QIcon(str(icon_path)))
        self.setMinimumSize(780, 640)
        self.resize(1080, 740)
        self._build_ui()

    def warm_up(self) -> None:
        """Load the engine and the local threat list while the user finds a link."""
        if self._preload is not None:
            self._thread_pool.start(TaskWorker(self._preload))

    def _build_ui(self) -> None:
        root = QWidget()
        layout = QVBoxLayout(root)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(0)

        self.pages = QStackedWidget()
        self.pages.addWidget(self._scrolling_column(self._build_form_page()))
        self.pages.addWidget(self._scrolling_column(self._build_progress_page()))
        layout.addWidget(self.pages, 1)

        footer = QHBoxLayout()
        footer.setContentsMargins(24, 8, 24, 12)
        footer.setSpacing(6)
        self.security_mark = QLabel()
        self.security_mark.setPixmap(icon_pixmap("shield", "light", 16, self.devicePixelRatioF()))
        self.security_label = QLabel()
        self.security_label.setObjectName("footer")
        self.security_label.setTextFormat(Qt.PlainText)
        footer.addStretch(1)
        for item in (self.security_mark, self.security_label):
            item.setVisible(self._protection_status is not None)
            footer.addWidget(item)
        footer.addStretch(1)
        layout.addLayout(footer)
        self._update_protection()
        self.setCentralWidget(root)
        self.url_edit.setFocus()

    @staticmethod
    def _scrolling_column(content: QWidget) -> QScrollArea:
        """Center one readable column; short windows scroll instead of clipping."""
        content.setObjectName("plain")
        content.setMaximumWidth(COLUMN_WIDTH)
        host = QWidget()
        row = QHBoxLayout(host)
        row.setContentsMargins(24, 16, 24, 12)
        row.addStretch(1)
        row.addWidget(content, 1000)
        row.addStretch(1)
        area = QScrollArea()
        area.setFrameShape(QFrame.NoFrame)
        area.setWidgetResizable(True)
        area.setHorizontalScrollBarPolicy(Qt.ScrollBarAlwaysOff)
        area.setFocusPolicy(Qt.NoFocus)
        area.setWidget(host)
        return area

    def _build_form_page(self) -> QWidget:
        page = QWidget()
        body = QVBoxLayout(page)
        body.setContentsMargins(0, 0, 0, 0)
        body.setSpacing(0)
        body.addStretch(2)
        heading = QLabel("Download a video")
        heading.setObjectName("pageHeading")
        # Windows already shows the app name in the title bar, so none is repeated.
        heading_row = QHBoxLayout()
        heading_row.addWidget(heading, 1)
        self.settings_button = QPushButton("Settings")
        self.settings_button.setObjectName("quietButton")
        set_action_icon(self.settings_button, "settings")
        self.settings_button.clicked.connect(self._open_settings)
        heading_row.addWidget(self.settings_button, 0, Qt.AlignVCenter)
        body.addLayout(heading_row)
        body.addSpacing(4)
        lead = QLabel("Paste a link to see its length and available resolutions.")
        lead.setObjectName("lead")
        lead.setWordWrap(True)
        body.addWidget(lead)
        body.addSpacing(24)

        self.link_bar = QFrame()
        self.link_bar.setObjectName("linkBar")
        bar = QHBoxLayout(self.link_bar)
        bar.setContentsMargins(16, 8, 8, 8)
        bar.setSpacing(8)
        self.url_edit = QLineEdit()
        self.url_edit.setObjectName("urlEdit")
        self.url_edit.setPlaceholderText("https://")
        self.url_edit.setAccessibleName("Video link")
        self.url_edit.setClearButtonEnabled(True)
        self.url_edit.textChanged.connect(self._source_changed)
        self.url_edit.returnPressed.connect(self._primary_action)
        self.url_edit.installEventFilter(self)
        bar.addWidget(self.url_edit, 1)
        self.paste_button = QPushButton("Paste")
        self.paste_button.setObjectName("textButton")
        set_action_icon(self.paste_button, "paste", "link")
        self.paste_button.clicked.connect(self._paste_link)
        bar.addWidget(self.paste_button)
        self.inspect_button = QPushButton("Inspect link")
        self.inspect_button.setObjectName("primaryButton")
        set_action_icon(self.inspect_button, "inspect", "primary")
        self.inspect_button.clicked.connect(self._inspect)
        bar.addWidget(self.inspect_button)
        body.addWidget(self.link_bar)

        self.inspect_progress = QProgressBar()
        self.inspect_progress.setObjectName("inspectProgress")
        self.inspect_progress.setRange(0, 0)
        self.inspect_progress.setTextVisible(False)
        # Reserve its height so the page does not jump when inspection starts.
        policy = self.inspect_progress.sizePolicy()
        policy.setRetainSizeWhenHidden(True)
        self.inspect_progress.setSizePolicy(policy)
        self.inspect_progress.hide()
        body.addSpacing(10)
        body.addWidget(self.inspect_progress)
        body.addSpacing(6)
        self.info_label = QLabel(IDLE_HINT)
        self.info_label.setObjectName("hint")
        self.info_label.setTextFormat(Qt.PlainText)
        self.info_label.setWordWrap(True)
        body.addWidget(self.info_label)

        self.error_banner = Banner("errorBanner", "alert", "error")
        self.preview_banner = Banner("noticeBanner", "alert", "link")
        for banner in (self.error_banner, self.preview_banner):
            body.addSpacing(8)
            body.addWidget(banner)
        self.result_card = self._build_result_card()
        self.result_card.hide()
        body.addSpacing(8)
        body.addWidget(self.result_card)
        body.addStretch(3)
        return page

    def _build_result_card(self) -> QFrame:
        card = QFrame()
        card.setObjectName("card")
        layout = QVBoxLayout(card)
        layout.setContentsMargins(20, 20, 20, 16)
        layout.setSpacing(16)
        summary = QHBoxLayout()
        summary.setSpacing(20)
        self.result_preview = Preview(256, 144, 44)
        summary.addWidget(self.result_preview, 0, Qt.AlignTop)
        details = QVBoxLayout()
        details.setSpacing(4)
        self.result_title = ElidedLabel()
        self.result_title.setObjectName("videoTitle")
        details.addWidget(self.result_title)
        self.result_meta = ElidedLabel()
        self.result_meta.setObjectName("hint")
        details.addWidget(self.result_meta)
        details.addStretch(1)
        quality_label = QLabel("Resolution")
        quality_label.setObjectName("fieldLabel")
        details.addWidget(quality_label)
        self.quality_combo = QComboBox()
        self.quality_combo.setAccessibleName("Resolution")
        self.quality_combo.setEnabled(False)
        self.quality_combo.addItem("Choose a video first", 0)
        details.addWidget(self.quality_combo)
        summary.addLayout(details, 1)
        layout.addLayout(summary)
        layout.addWidget(self._separator())

        actions = QHBoxLayout()
        actions.setSpacing(8)
        actions.addWidget(QLabel("Save to"))
        self.folder_label = ElidedLabel(Qt.ElideMiddle)
        self.folder_label.setObjectName("folderLabel")
        actions.addWidget(self.folder_label, 1)
        folder_button = QPushButton("Change")
        folder_button.setObjectName("textButton")
        set_action_icon(folder_button, "folder", "link")
        folder_button.clicked.connect(self._open_settings)
        actions.addWidget(folder_button)
        self.download_button = QPushButton("Download")
        self.download_button.setObjectName("primaryButton")
        set_action_icon(self.download_button, "download", "primary")
        self.download_button.setMinimumWidth(160)
        self.download_button.setEnabled(False)
        self.download_button.clicked.connect(self._download)
        actions.addWidget(self.download_button)
        layout.addLayout(actions)
        self._update_folder_label()
        return card

    def _build_progress_page(self) -> QWidget:
        page = QWidget()
        body = QVBoxLayout(page)
        body.setContentsMargins(0, 0, 0, 0)
        body.addStretch(1)
        card = QFrame()
        card.setObjectName("card")
        layout = QVBoxLayout(card)
        layout.setContentsMargins(32, 24, 32, 20)
        layout.setSpacing(0)
        self.preview = Preview(400, 225, 64)
        self.preview_image = self.preview.image
        self.play_mark = self.preview.mark
        layout.addWidget(self.preview, 0, Qt.AlignHCenter)
        layout.addSpacing(16)
        self.progress_title = ElidedLabel()
        self.progress_title.setObjectName("videoTitle")
        self.progress_title.setAlignment(Qt.AlignCenter)
        layout.addWidget(self.progress_title)
        layout.addSpacing(12)

        heading = QHBoxLayout()
        self.progress_heading = QLabel("Downloading")
        self.progress_heading.setObjectName("progressHeading")
        self.progress_percent = QLabel()
        self.progress_percent.setObjectName("progressPercent")
        heading.addWidget(self.progress_heading, 0, Qt.AlignBottom)
        heading.addStretch(1)
        heading.addWidget(self.progress_percent, 0, Qt.AlignBottom)
        layout.addLayout(heading)
        layout.addSpacing(8)
        self.progress_bar = QProgressBar()
        self.progress_bar.setRange(0, 1000)
        self.progress_bar.setValue(0)
        self.progress_bar.setTextVisible(False)
        layout.addWidget(self.progress_bar)
        layout.addSpacing(14)

        # Both rows share one slot: live figures while downloading, text otherwise.
        self.progress_stats = QWidget()
        self.progress_stats.setObjectName("plain")
        stats = QHBoxLayout(self.progress_stats)
        stats.setContentsMargins(0, 0, 0, 0)
        self.speed_stat = Stat("Speed")
        self.size_stat = Stat("Downloaded")
        self.time_stat = Stat("Time left")
        for stat in (self.speed_stat, self.size_stat, self.time_stat):
            stats.addWidget(stat, 1)
        layout.addWidget(self.progress_stats)
        self.progress_details = QLabel("Preparing…")
        self.progress_details.setObjectName("hint")
        self.progress_details.setTextFormat(Qt.PlainText)
        self.progress_details.setAlignment(Qt.AlignCenter)
        self.progress_details.setWordWrap(True)
        layout.addWidget(self.progress_details)
        self.status_label = QLabel("")
        self.status_label.setObjectName("hint")
        self.status_label.setTextFormat(Qt.PlainText)
        self.status_label.setAlignment(Qt.AlignCenter)
        self.status_label.setWordWrap(True)
        layout.addWidget(self.status_label)
        layout.addSpacing(12)

        actions = QHBoxLayout()
        actions.setSpacing(8)
        actions.addStretch(1)
        self.back_button = QPushButton("Cancel")
        set_action_icon(self.back_button, "cancel")
        self.back_button.clicked.connect(self._header_action)
        self.open_folder_button = QPushButton("Open folder")
        self.open_folder_button.setObjectName("primaryButton")
        set_action_icon(self.open_folder_button, "open-folder", "primary")
        self.open_folder_button.clicked.connect(self._open_result_folder)
        self.retry_button = QPushButton("Retry download")
        self.retry_button.setObjectName("primaryButton")
        set_action_icon(self.retry_button, "download", "primary")
        self.retry_button.clicked.connect(self._retry_download)
        self.new_link_button = QPushButton("Download another video")
        set_action_icon(self.new_link_button, "back")
        self.new_link_button.clicked.connect(self._reset_to_form)
        for button in (self.back_button, self.new_link_button, self.retry_button, self.open_folder_button):
            button.setVisible(button is self.back_button)
            actions.addWidget(button)
        actions.addStretch(1)
        layout.addLayout(actions)
        body.addWidget(card)
        body.addStretch(1)
        return page

    @staticmethod
    def _separator() -> QFrame:
        line = QFrame()
        line.setObjectName("separator")
        line.setFixedHeight(1)
        return line

    def eventFilter(self, watched, event) -> bool:
        if watched is self.url_edit and event.type() in {QEvent.FocusIn, QEvent.FocusOut}:
            # The frame around the field and its buttons shows the keyboard focus.
            self.link_bar.setProperty("active", event.type() == QEvent.FocusIn)
            self.link_bar.style().unpolish(self.link_bar)
            self.link_bar.style().polish(self.link_bar)
        return super().eventFilter(watched, event)

    def _update_protection(self) -> None:
        if self._protection_status:
            self.security_label.setText(self._protection_status())

    def _paste_link(self) -> None:
        """Pasting never contacts the site. Inspection stays an explicit action."""
        text = QGuiApplication.clipboard().text().strip()
        if text:
            self.url_edit.setText(text[:4096])
        self.url_edit.setFocus()

    def _emphasize_inspection(self, primary: bool) -> None:
        """Only one action leads: inspecting first, then downloading."""
        self.inspect_button.setObjectName("primaryButton" if primary else "")
        set_action_icon(self.inspect_button, "inspect", "primary" if primary else "light")
        self.inspect_button.style().unpolish(self.inspect_button)
        self.inspect_button.style().polish(self.inspect_button)

    def _clear_video(self) -> None:
        self._emphasize_inspection(True)
        self._thumbnail_generation += 1
        self._thumbnail = None
        self._show_thumbnail(None)
        self._video = None
        self._inspected_url = None
        self.quality_combo.clear()
        self.quality_combo.addItem("Choose a video first", 0)
        self.quality_combo.setEnabled(False)
        self.result_card.hide()
        self.preview_banner.hide()
        self.error_banner.hide()
        self.info_label.setText(IDLE_HINT)
        self.info_label.show()

    def _source_changed(self, value: str) -> None:
        # Editing is local only. Inspection starts exclusively from the action.
        self._clear_video()

    def _primary_action(self) -> None:
        if self._busy:
            return
        if self._video and self._inspected_url == self.url_edit.text().strip():
            self._download()
        else:
            self._inspect()

    def _inspect(self) -> None:
        if self._busy or self._video is not None:
            return
        try:
            self._inspected_url = validate_public_url(self.url_edit.text())
        except ValueError as exc:
            self._show_error(AppError(ErrorCode.INVALID_LINK, str(exc)))
            return
        self.error_banner.hide()
        self._set_busy(True)
        self._set_inspecting(True)
        worker = TaskWorker(
            self._inspect_video.execute, self.url_edit.text(), self._settings.proxy_url
        )
        worker.signals.succeeded.connect(self._inspection_succeeded)
        worker.signals.failed.connect(self._operation_failed)
        worker.signals.finished.connect(self._inspection_finished)
        self._inspect_worker = worker
        self._thread_pool.start(worker)

    def _set_inspecting(self, active: bool) -> None:
        for timer in self._stage_timers:
            timer.stop()
            timer.deleteLater()
        self._stage_timers.clear()
        self.inspect_progress.setVisible(active)
        self.inspect_button.setText("Inspecting…" if active else "Inspect link")
        self.info_label.setText(INSPECTION_STAGES[0][1] if active else IDLE_HINT)
        self.info_label.setVisible(active or (self._video is None and self.error_banner.isHidden()))
        for delay, text in INSPECTION_STAGES[1:] if active else ():
            timer = QTimer(self)
            timer.setSingleShot(True)
            timer.timeout.connect(lambda message=text: self.info_label.setText(message))
            timer.start(delay)
            self._stage_timers.append(timer)

    def _inspection_succeeded(self, video: VideoInfo) -> None:
        self._video = video
        self.result_title.set_full_text(sanitize_display_text(video.title, fallback="Untitled video"))
        known = video.duration_seconds is not None and video.duration_seconds > 0
        duration = format_duration(video.duration_seconds) if known else ""
        source = urlsplit(self._inspected_url or video.webpage_url).hostname or ""
        self.result_meta.set_full_text(sanitize_display_text(" · ".join(filter(None, (
            duration or "Length not reported", source.removeprefix("www."), video.uploader)))))
        self.result_preview.show_duration(duration)
        if video.likely_preview:
            self.preview_banner.show_message(
                "This looks like a short preview",
                f"The page only offered a {duration} clip. Inspect the link again, or copy the link "
                "of the page that plays the full video.")
        self.result_card.show()
        self._emphasize_inspection(False)
        self.quality_combo.clear()
        max_quality = video.qualities[0]
        if max_quality.height > 0:
            self.quality_combo.addItem(f"Best · {max_quality.label}", max_quality.height)
        else:
            self.quality_combo.addItem(max_quality.label, max_quality.height)
        for quality in video.qualities[1:-1]:
            self.quality_combo.addItem(quality.label, quality.height)
        if len(video.qualities) > 1:
            min_quality = video.qualities[-1]
            self.quality_combo.addItem(f"Smallest · {min_quality.label}", min_quality.height)
        self.quality_combo.setEnabled(True)
        covers = tuple(filter(None, (video.thumbnail_url, *video.alternative_covers)))
        if covers:
            self._load_cover(load_thumbnail, covers, self._settings.proxy_url, video.webpage_url)

    def _load_cover(self, task: Callable, *arguments: object) -> None:
        generation = self._thumbnail_generation
        worker = TaskWorker(task, *arguments)
        worker.signals.succeeded.connect(
            lambda image, token=generation: self._thumbnail_loaded(image, token)
        )
        worker.signals.finished.connect(
            lambda current=worker: self._thumbnail_workers.remove(current)
        )
        self._thumbnail_workers.append(worker)
        self._thread_pool.start(worker)

    def _thumbnail_loaded(self, image: QImage | None, token: int) -> None:
        if token != self._thumbnail_generation or image is None:
            return
        self._thumbnail = image
        self._show_thumbnail(image)

    def _show_thumbnail(self, image: QImage | None) -> None:
        self.preview.show_image(image)
        self.result_preview.show_image(image)

    def _inspection_finished(self) -> None:
        self._inspect_worker = None
        self._set_inspecting(False)
        self._set_busy(False)
        self._update_protection()
        if self._video is not None:
            self.download_button.setFocus()

    def _download(self) -> None:
        if self._busy or self._video is None:
            return
        height = int(self.quality_combo.currentData())
        source_url = self._inspected_url or self._video.webpage_url
        title = sanitize_display_text(self._video.title, fallback="Your video")
        self._start_download(source_url, title, height)

    def _retry_download(self) -> None:
        if not self._busy and self._retry_request:
            self._start_download(*self._retry_request)

    def _start_download(self, source_url: str, title: str, height: int) -> None:
        self._retry_request = (source_url, title, height)
        self._reset_after_download = False
        # The cover belongs to the download now; clearing the form must not drop it.
        thumbnail = self._thumbnail
        self.url_edit.blockSignals(True)
        self.url_edit.clear()
        self.url_edit.blockSignals(False)
        self._clear_video()
        self._thumbnail = thumbnail
        self._show_thumbnail(thumbnail)
        self._last_result = None
        self._progress_view = ProgressPresenter()
        self.progress_title.set_full_text(title)
        self._show_progress_actions(self.back_button)
        self.back_button.setEnabled(True)
        self._set_complete(False)
        self.pages.setCurrentIndex(1)
        self._set_busy(True)
        self._update_progress(DownloadProgress(ProgressState.PREPARING, message="Preparing download"))
        worker = DownloadWorker(
            self._download_video.execute,
            source_url,
            self._settings.download_directory,
            height,
            self._settings.proxy_url,
        )
        self._download_worker = worker
        worker.signals.progress.connect(self._update_progress)
        worker.signals.succeeded.connect(self._download_succeeded)
        worker.signals.failed.connect(self._download_failed)
        worker.signals.finished.connect(self._download_finished)
        self._thread_pool.start(worker)

    def _show_progress_actions(self, *visible: QPushButton) -> None:
        for button in (self.back_button, self.new_link_button, self.retry_button, self.open_folder_button):
            button.setVisible(button in visible)

    def _set_complete(self, complete: bool) -> None:
        self.progress_bar.setProperty("complete", complete)
        self.progress_bar.style().unpolish(self.progress_bar)
        self.progress_bar.style().polish(self.progress_bar)

    def _show_figures(self, visible: bool) -> None:
        self.progress_stats.setVisible(visible)
        self.progress_details.setVisible(not visible)

    def _update_progress(self, progress: DownloadProgress) -> None:
        if progress.state in {ProgressState.PREPARING, ProgressState.PROCESSING}:
            self._show_figures(False)
            self.progress_percent.clear()
            self.progress_bar.setRange(0, 0)
            self.progress_details.setText(progress.message or (
                "Preparing…" if progress.state == ProgressState.PREPARING
                else "Finalizing video…"
            ))
            self.progress_heading.setText("Preparing" if progress.state == ProgressState.PREPARING
                                          else ("Validating" if "validat" in progress.message.lower()
                                                else "Processing"))
            self.status_label.clear()
            return
        if progress.state == ProgressState.FINISHED:
            return  # The success signal confirms validation and publication.
        view = self._progress_view.update(progress)
        self.progress_details.setText(view.details)
        self.speed_stat.value.setText(view.speed)
        self.size_stat.value.setText(view.downloaded)
        self.time_stat.value.setText(view.remaining)
        self._show_figures(True)
        self.progress_heading.setText("Downloading")
        self.status_label.clear()
        if view.fraction is None:
            self.progress_bar.setRange(0, 0)
            self.progress_percent.clear()
        else:
            self.progress_percent.setText(f"{int(view.fraction * 100)}%")
            self.progress_bar.setRange(0, 1000)
            self.progress_bar.setValue(round(view.fraction * 1000))

    def _download_succeeded(self, result: DownloadResult) -> None:
        if self._reset_after_download:
            return
        self._last_result = result
        self.progress_bar.setRange(0, 1000)
        self.progress_bar.setValue(1000)
        self._set_complete(True)
        self._show_figures(False)
        self.progress_heading.setText("Completed")
        self.progress_percent.setText("100%")
        self.progress_details.setText("Saved · video format verified")
        self.status_label.setText(self._describe_file(result.file_path))
        self._show_progress_actions(self.new_link_button, self.open_folder_button)
        self.open_folder_button.setFocus()
        if self._thumbnail is None:
            self._load_cover(frame_from_file, result.file_path)
        if not result.quality_matches:
            QMessageBox.warning(
                self,
                "Quality changed",
                f"The source delivered {result.actual_height}p instead of "
                f"{result.requested_height}p. The saved file was not relabeled.",
            )

    @staticmethod
    def _describe_file(path: Path) -> str:
        name = sanitize_display_text(path.name)
        try:
            return f"{name} · {format_bytes(path.stat().st_size)}"
        except OSError:
            return name

    def _download_failed(self, error: Exception) -> None:
        app_error = self._normalize_error(error)
        if app_error.code == ErrorCode.CANCELLED or self._reset_after_download:
            self._reset_after_download = True
            return
        self.progress_bar.setRange(0, 1000)
        self.progress_bar.setValue(0)
        self.progress_heading.setText("Failed")
        self._show_figures(False)
        self.progress_percent.clear()
        self.progress_details.setText("Download stopped")
        self.status_label.setText(sanitize_display_text(app_error.user_message, fallback="Download failed"))
        self._show_progress_actions(self.new_link_button,
                                    *([self.retry_button] if self._retry_request else []))
        self.retry_button.setEnabled(False)
        self.new_link_button.setEnabled(False)

    def _download_finished(self) -> None:
        self._download_worker = None
        self._set_busy(False)
        self._update_protection()
        self.back_button.setEnabled(True)
        self.retry_button.setEnabled(True)
        self.new_link_button.setEnabled(True)
        if self._reset_after_download:
            self._reset_to_form()

    def _header_action(self) -> None:
        if self._last_result is not None:
            self._reset_to_form()
            return
        if self._download_worker is not None:
            answer = QMessageBox.question(
                self, "Cancel download?", "Do you want to cancel this download?",
                QMessageBox.Yes | QMessageBox.No, QMessageBox.No,
            )
            if answer != QMessageBox.Yes:
                return
            # Worker signals can arrive while Qt runs the confirmation dialog.
            # Recheck ownership, then wait for staging cleanup before returning.
            if self._download_worker is None:
                self._reset_to_form()
                return
            self._reset_after_download = True
            self.back_button.setEnabled(False)
            self.status_label.setText("Cancelling…")
            self._download_worker.cancel()
        else:
            self._reset_to_form()

    def _reset_to_form(self) -> None:
        if self._download_worker is not None:
            return
        self._retry_request = None
        self._last_result = None
        self._clear_video()
        self.progress_title.set_full_text("")
        self.pages.setCurrentIndex(0)
        self._update_folder_label()
        self.url_edit.setFocus()

    def _open_result_folder(self) -> None:
        if self._last_result is not None:
            QDesktopServices.openUrl(QUrl.fromLocalFile(str(self._last_result.file_path.parent)))

    def _operation_failed(self, error: Exception) -> None:
        self._show_error(self._normalize_error(error))

    @staticmethod
    def _normalize_error(error: Exception) -> AppError:
        if isinstance(error, AppError):
            return error
        return AppError(
            ErrorCode.ENGINE,
            "An unexpected error occurred while processing this source.",
        )

    def _show_error(self, error: AppError) -> None:
        title = ERROR_TITLES.get(error.code, "Download failed")
        self.info_label.hide()
        self.error_banner.show_message(title, sanitize_display_text(error.user_message, fallback=title))
        self.url_edit.setFocus()

    def _set_busy(self, busy: bool) -> None:
        self._busy = busy
        self.url_edit.setEnabled(not busy)
        self.paste_button.setEnabled(not busy)
        self.inspect_button.setEnabled(not busy)
        self.download_button.setEnabled(not busy and self._video is not None)
        self.settings_button.setEnabled(not busy)
        self.quality_combo.setEnabled(not busy and self._video is not None)

    def _update_folder_label(self) -> None:
        self.folder_label.set_full_text(sanitize_display_text(str(self._settings.download_directory)))

    def _open_settings(self) -> None:
        previous_proxy = self._settings.proxy_url
        SettingsDialog(self._settings, self).exec()
        self._update_folder_label()
        if previous_proxy != self._settings.proxy_url:
            self._source_changed(self.url_edit.text())

    def closeEvent(self, event) -> None:
        if self._download_worker is not None:
            answer = QMessageBox.question(
                self,
                "Download in progress",
                "Cancel the active download and close?",
                QMessageBox.Yes | QMessageBox.No,
                QMessageBox.No,
            )
            if answer != QMessageBox.Yes:
                event.ignore()
                return
            self._download_worker.cancel()
        event.accept()
