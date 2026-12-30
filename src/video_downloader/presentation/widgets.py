"""Small reusable pieces of the main window."""
from __future__ import annotations

from PySide6.QtCore import QEvent, QRectF, QSize, Qt
from PySide6.QtGui import QImage, QPainter, QPainterPath, QPixmap
from PySide6.QtWidgets import QFrame, QHBoxLayout, QLabel, QSizePolicy, QVBoxLayout, QWidget

from video_downloader.presentation.icons import icon_pixmap


def cover_pixmap(image: QImage, size: QSize, ratio: float = 1.0, radius: int = 10) -> QPixmap:
    """Fill the frame without stretching, with rounded corners."""
    target = QSize(round(size.width() * ratio), round(size.height() * ratio))
    source = QPixmap.fromImage(image)
    # Enlarging a tiny cover only blurs it. Center it on the frame instead.
    if source.width() >= target.width() / 2 and source.height() >= target.height() / 2:
        source = source.scaled(target, Qt.KeepAspectRatioByExpanding, Qt.SmoothTransformation)
    result = QPixmap(target)
    result.fill(Qt.transparent)
    painter = QPainter(result)
    painter.setRenderHint(QPainter.Antialiasing)
    path = QPainterPath()
    path.addRoundedRect(QRectF(result.rect()), radius * ratio, radius * ratio)
    painter.setClipPath(path)
    painter.drawPixmap((target.width() - source.width()) // 2, (target.height() - source.height()) // 2, source)
    painter.end()
    result.setDevicePixelRatio(ratio)
    return result


class Preview(QFrame):
    """A 16:9 cover with a play mark and an optional duration badge."""

    def __init__(self, width: int, height: int, mark: int) -> None:
        super().__init__()
        self.setObjectName("preview")
        self.setFixedSize(width, height)
        self.image = QLabel(self)
        self.image.setGeometry(0, 0, width, height)
        self.mark = QLabel(self)
        self.mark.setObjectName("playMark")
        self.mark.setAlignment(Qt.AlignCenter)
        self.mark.setGeometry((width - mark) // 2, (height - mark) // 2, mark, mark)
        self.mark.setStyleSheet(f"border-radius: {mark // 2}px;")
        self.mark.setPixmap(icon_pixmap("play", "primary", mark // 2, self.devicePixelRatioF()))
        self.badge = QLabel(self)
        self.badge.setObjectName("durationBadge")
        self.badge.hide()

    def show_image(self, image: QImage | None) -> None:
        if image is None or image.isNull():
            self.image.clear()
        else:
            self.image.setPixmap(cover_pixmap(image, self.size(), self.devicePixelRatioF()))

    def show_duration(self, text: str) -> None:
        self.badge.setText(text)
        self.badge.setVisible(bool(text))
        self.badge.adjustSize()
        self.badge.move(self.width() - self.badge.width() - 8, self.height() - self.badge.height() - 8)


class Banner(QFrame):
    """Explain a problem next to the control that solves it."""

    def __init__(self, kind: str, icon: str, role: str) -> None:
        super().__init__()
        self.setObjectName(kind)
        layout = QHBoxLayout(self)
        layout.setContentsMargins(16, 12, 16, 12)
        layout.setSpacing(12)
        mark = QLabel()
        mark.setPixmap(icon_pixmap(icon, role, 20, self.devicePixelRatioF()))
        layout.addWidget(mark, 0, Qt.AlignTop)
        text = QVBoxLayout()
        text.setSpacing(2)
        self.title = QLabel()
        self.title.setObjectName("bannerTitle")
        self.message = QLabel()
        for label in (self.title, self.message):
            label.setTextFormat(Qt.PlainText)
            label.setWordWrap(True)
            text.addWidget(label)
        layout.addLayout(text, 1)
        self.hide()

    def show_message(self, title: str, message: str) -> None:
        self.title.setText(title)
        self.message.setText(message)
        self.setAccessibleName(f"{title}. {message}")
        self.show()


class ElidedLabel(QLabel):
    """Keep long untrusted titles on one line; the tooltip has the full text."""

    def __init__(self, mode: Qt.TextElideMode = Qt.ElideRight) -> None:
        super().__init__()
        self._mode = mode
        self._full = ""
        self.setTextFormat(Qt.PlainText)
        self.setSizePolicy(QSizePolicy.Ignored, QSizePolicy.Preferred)

    def set_full_text(self, text: str) -> None:
        self._full = text
        self.setToolTip(text)
        self._elide()

    def full_text(self) -> str:
        return self._full

    def _elide(self) -> None:
        self.setText(self.fontMetrics().elidedText(self._full, self._mode, max(0, self.width())))

    def resizeEvent(self, event) -> None:
        super().resizeEvent(event)
        self._elide()

    def changeEvent(self, event) -> None:
        super().changeEvent(event)
        if event.type() in {QEvent.FontChange, QEvent.StyleChange}:
            self._elide()


class Stat(QWidget):
    def __init__(self, label: str) -> None:
        super().__init__()
        self.setObjectName("plain")
        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(0)
        self.value = QLabel("—")
        self.value.setObjectName("statValue")
        caption = QLabel(label)
        caption.setObjectName("statLabel")
        for item in (self.value, caption):
            item.setAlignment(Qt.AlignCenter)
            layout.addWidget(item)
