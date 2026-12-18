#!/usr/bin/env python3
"""Draws the synthetic Android screens used by the fake-adb fixtures.

Run once; the PNGs are committed so tests need no image library:

    python3 scripts/make-fixture-screens.py
"""
from PIL import Image, ImageDraw

W, H = 1080, 2400
BG = (245, 246, 248)
CARD = (255, 255, 255)
INK = (32, 33, 36)
MUTED = (110, 114, 122)
ACCENT = (52, 89, 209)

FONT = None


def load_font(size):
    from PIL import ImageFont

    for path in (
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    ):
        try:
            return ImageFont.truetype(path, size)
        except OSError:
            continue
    return ImageFont.load_default()


FONT = load_font


def screen():
    img = Image.new("RGB", (W, H), BG)
    return img, ImageDraw.Draw(img)


def status_bar(d):
    d.rectangle([0, 0, W, 96], fill=BG)
    d.text((36, 40), "9:41", font=FONT(34), fill=INK)
    d.text((W - 210, 40), "4G  100%", font=FONT(30), fill=INK)


def home():
    img, d = screen()
    status_bar(d)
    d.text((48, 150), "Senin, 18 Desember", font=FONT(38), fill=MUTED)
    d.text((48, 200), "Aplikasi", font=FONT(64), fill=INK)

    icons = [
        ("Pengaturan", (52, 89, 209)),
        ("Play Store", (28, 160, 96)),
        ("Kamera", (70, 70, 78)),
        ("Chrome", (214, 74, 58)),
    ]
    x0, y0, step = 90, 340, 260
    for i, (name, color) in enumerate(icons):
        x = x0 + i * step
        d.rounded_rectangle([x, y0, x + 160, y0 + 160], radius=40, fill=color)
        d.text((x + 30, y0 + 44), name[0], font=FONT(72), fill=(255, 255, 255))
        d.text((x - 8, y0 + 186), name, font=FONT(28), fill=INK)

    d.rounded_rectangle([48, 700, W - 48, 860], radius=36, fill=CARD)
    d.text((84, 740), "Tidak ada notifikasi", font=FONT(34), fill=MUTED)
    img.save("scripts/fixtures/screen-home.png")


def settings():
    img, d = screen()
    status_bar(d)
    d.text((48, 140), "Pengaturan", font=FONT(58), fill=INK)
    rows = [
        ("Jaringan & internet", "Wi-Fi, data seluler"),
        ("Aplikasi", "4 aplikasi terpasang"),
        ("Baterai", "87%"),
        ("Tentang ponsel", "Versi Android 14"),
    ]
    y = 300
    for title, sub in rows:
        d.rounded_rectangle([48, y, W - 48, y + 200], radius=32, fill=CARD)
        d.text((88, y + 44), title, font=FONT(40), fill=INK)
        d.text((88, y + 108), sub, font=FONT(28), fill=MUTED)
        y += 220
    img.save("scripts/fixtures/screen-settings.png")


def about():
    img, d = screen()
    status_bar(d)
    d.text((48, 140), "Tentang ponsel", font=FONT(58), fill=INK)
    rows = [
        ("Perangkat", "Pixel 6"),
        ("Model", "GB7N6"),
        ("Versi Android", "14"),
        ("Build", "UQ1A.240205.004"),
    ]
    y = 300
    for title, value in rows:
        d.rounded_rectangle([48, y, W - 48, y + 180], radius=32, fill=CARD)
        d.text((88, y + 40), title, font=FONT(32), fill=MUTED)
        d.text((88, y + 92), value, font=FONT(42), fill=INK if title == "Versi Android" else MUTED)
        y += 200
    d.rounded_rectangle([48, y + 40, W - 48, y + 150], radius=32, fill=ACCENT)
    d.text((430, y + 80), "OK", font=FONT(38), fill=(255, 255, 255))
    img.save("scripts/fixtures/screen-about.png")


if __name__ == "__main__":
    home()
    settings()
    about()
    print("wrote scripts/fixtures/screen-{home,settings,about}.png")
