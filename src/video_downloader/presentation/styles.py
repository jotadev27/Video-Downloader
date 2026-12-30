"""One visual system: a 4 px grid, 8 px controls, 12 px cards, blue for actions."""
from pathlib import Path

_CHEVRON = (Path(__file__).resolve().parents[1] / "assets/chevron-down.svg").as_posix()

APP_STYLE = """
QWidget {
    background: #f5f6f8;
    color: #30343b;
    font-family: "Segoe UI Variable Text", "Segoe UI", "Noto Sans", sans-serif;
    font-size: 14px;
}
QLabel, QWidget#plain { background: transparent; }
QLabel#pageHeading { font-size: 30px; font-weight: 700; color: #242b35; }
QLabel#lead { color: #596575; font-size: 15px; }
QLabel#hint { color: #596575; font-size: 13px; }
QLabel#footer { color: #596575; font-size: 12px; }

QFrame#card { background: #ffffff; border: 1px solid #dfe4ec; border-radius: 12px; }
QFrame#linkBar { background: #ffffff; border: 1px solid #aab5c3; border-radius: 12px; }
QFrame#linkBar[active="true"] { border: 2px solid #347fe4; }
QFrame#separator { background: #e7e9ed; border: 0; }

QLineEdit, QComboBox {
    background: #ffffff;
    color: #30343b;
    border: 1px solid #aab5c3;
    border-radius: 8px;
    padding: 8px 12px;
    min-height: 22px;
    selection-background-color: #2167bb;
    selection-color: #ffffff;
}
QLineEdit:focus, QComboBox:focus { border: 2px solid #347fe4; padding: 7px 11px; }
QLineEdit:disabled, QComboBox:disabled { background: #fafbfd; color: #7b8490; }
QLineEdit#urlEdit, QLineEdit#urlEdit:focus, QLineEdit#urlEdit:disabled {
    background: #ffffff; border: 0; padding: 8px 4px; font-size: 15px;
}
QComboBox::drop-down { border: 0; width: 32px; }
QComboBox::down-arrow { image: url("CHEVRON"); width: 12px; height: 12px; }
QComboBox QAbstractItemView {
    background: #ffffff;
    color: #30343b;
    border: 1px solid #dfe4ec;
    border-radius: 8px;
    outline: 0;
    padding: 4px;
    selection-background-color: #dceaff;
    selection-color: #203c63;
}
QComboBox QAbstractItemView::item { min-height: 32px; padding: 0 8px; border-radius: 6px; }

QPushButton {
    background: #eef0f3;
    color: #3d4249;
    border: 2px solid transparent;
    border-radius: 8px;
    padding: 8px 16px;
    min-height: 20px;
    font-weight: 600;
}
QPushButton:hover { background: #e2e6eb; }
QPushButton:pressed { background: #d2dce9; }
QPushButton:focus { border-color: #265da3; }
QPushButton:disabled { background: #f0f2f5; color: #677384; }
QPushButton#quietButton { background: transparent; padding: 6px 12px; }
QPushButton#quietButton:hover { background: #eef0f3; }
QPushButton#quietButton:pressed { background: #d7dee7; }
QPushButton#textButton { background: transparent; color: #245ba4; padding: 6px 10px; }
QPushButton#textButton:hover { background: #edf3fc; color: #174b91; }
QPushButton#textButton:pressed { background: #dceaff; color: #123b73; }
QPushButton#textButton:disabled { color: #677384; }
QPushButton#primaryButton {
    background: #2167bb; color: #ffffff; padding: 9px 22px; font-weight: 700;
}
QPushButton#primaryButton:hover { background: #226dce; }
QPushButton#primaryButton:pressed { background: #174d91; }
QPushButton#primaryButton:focus { border-color: #123b73; }
QPushButton#primaryButton:disabled { background: #dce5f0; color: #536170; }

QLabel#videoTitle { font-size: 18px; font-weight: 700; color: #242b35; }
QLabel#fieldLabel { color: #414b59; font-size: 13px; font-weight: 600; }
QLabel#folderLabel { color: #30343b; font-weight: 600; }
QLabel#durationBadge {
    background: rgba(25, 43, 68, 215); color: #ffffff; border-radius: 6px;
    padding: 2px 7px; font-size: 12px; font-weight: 700;
}
QFrame#preview { border: 0; border-radius: 10px; background: #eaf1fa; }
QLabel#playMark { background: rgba(25, 43, 68, 175); border-radius: 32px; }

QFrame#noticeBanner { background: #edf3fc; border: 1px solid #c6d9f5; border-radius: 10px; }
QFrame#noticeBanner QLabel { color: #203c63; }
QFrame#errorBanner { background: #fdf1f1; border: 1px solid #f0c4c4; border-radius: 10px; }
QFrame#errorBanner QLabel { color: #7a2323; }
QLabel#bannerTitle { font-weight: 700; }
QLabel#errorText { color: #a32d2d; font-size: 13px; }

QProgressBar { background: #dfe4ec; border: 0; border-radius: 4px; min-height: 8px; max-height: 8px; }
QProgressBar::chunk { background: #347fe4; border-radius: 4px; }
QProgressBar[complete="true"]::chunk { background: #21805c; }
QProgressBar#inspectProgress { min-height: 4px; max-height: 4px; border-radius: 2px; }
QProgressBar#inspectProgress::chunk { border-radius: 2px; }
QLabel#progressHeading { font-size: 15px; font-weight: 700; color: #414b59; }
QLabel#progressPercent { font-size: 30px; font-weight: 700; color: #242b35; }
QLabel#statValue { font-size: 16px; font-weight: 700; color: #242b35; }
QLabel#statLabel { font-size: 12px; color: #596575; }
QScrollBar:vertical { background: transparent; width: 10px; margin: 2px; }
QScrollBar::handle:vertical { background: #aab5c3; border-radius: 3px; min-height: 32px; }
QScrollBar::add-line:vertical, QScrollBar::sub-line:vertical { height: 0; }
QScrollBar::add-page:vertical, QScrollBar::sub-page:vertical { background: transparent; }
QToolTip { background: #ffffff; color: #30343b; border: 1px solid #dfe4ec; padding: 4px; }
""".replace("CHEVRON", _CHEVRON)
