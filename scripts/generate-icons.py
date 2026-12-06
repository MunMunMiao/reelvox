#!/usr/bin/env python3
"""Regenerate OS icons from reelvox-app-icon.svg on macOS (Python + Pillow + iconutil)."""

import math
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET

from PIL import Image, ImageDraw, ImageFilter


ICON_DIR = Path(__file__).resolve().parents[1] / "resources/icons"
NS = {"svg": "http://www.w3.org/2000/svg"}
RASTER_SIZE = 4096
SCALE = RASTER_SIZE / 64
ICO_SIZES = (16, 24, 32, 48, 64, 128, 256)


def arc_points(start, end, radius, large, sweep):
    """Tessellate a circular SVG arc with < 0.01 supersampled-pixel error."""
    dx, dy = (start[0] - end[0]) / 2, (start[1] - end[1]) / 2
    distance_sq = dx * dx + dy * dy
    factor = math.sqrt(max(0, (radius * radius - distance_sq) / distance_sq))
    if large == sweep:
        factor = -factor
    center = ((start[0] + end[0]) / 2 + factor * dy,
              (start[1] + end[1]) / 2 - factor * dx)
    angle = math.atan2(start[1] - center[1], start[0] - center[0])
    delta = (math.atan2(end[1] - center[1], end[0] - center[0]) - angle) % math.tau
    if not sweep:
        delta -= math.tau
    steps = max(1, math.ceil(abs(delta) / 0.005))
    return [(center[0] + radius * math.cos(angle + delta * t / steps),
             center[1] + radius * math.sin(angle + delta * t / steps))
            for t in range(1, steps + 1)]


def sector_points(data):
    # The canonical windows use only absolute M/L and circular, unrotated A arcs.
    tokens = iter(re.findall(r"[A-Za-z]|-?\d+(?:\.\d+)?", data))
    points, corners = [], []
    for command in tokens:
        if command in ("M", "L"):
            point = (float(next(tokens)), float(next(tokens)))
            points.append(point)
            corners.append(point)
        elif command == "A":
            rx, ry, rotation, large, sweep, x, y = [float(next(tokens)) for _ in range(7)]
            assert rx == ry and rotation == 0, "only circular unrotated arcs are supported"
            points.extend(arc_points(points[-1], (x, y), rx, large, sweep))
            corners.append((x, y))
        elif command == "Z":
            points.append(points[0])
        else:
            raise ValueError(f"unsupported canonical SVG path command: {command}")
    return points, corners


def expanded_sector(data, offset):
    _, (a, b, c, d) = sector_points(data)
    values = [float(value) for value in re.findall(r"-?\d+(?:\.\d+)?", data)]
    outer, inner = values[2], values[11]
    assert a[1] == b[1] and c[1] == d[1], "canonical sector must be upright"
    outer_center = ((a[0] + b[0]) / 2,
                    a[1] + math.sqrt(outer * outer - ((b[0] - a[0]) / 2) ** 2))
    inner_center = ((c[0] + d[0]) / 2,
                    c[1] + math.sqrt(inner * inner - ((c[0] - d[0]) / 2) ** 2))

    def radial(point, center, radius):
        return tuple(center[j] + (point[j] - center[j]) * radius / math.dist(point, center)
                     for j in (0, 1))

    def shifted(point, start, end):
        length = math.dist(start, end)
        return (point[0] + offset * (end[1] - start[1]) / length,
                point[1] - offset * (end[0] - start[0]) / length)

    start = radial(a, outer_center, outer + offset)
    points = [start]
    for end, radius, sweep in (
            (radial(b, outer_center, outer + offset), outer + offset, 1),
            (shifted(b, b, c), offset, 1),
            (shifted(c, b, c), 0, 0),
            (radial(c, inner_center, inner - offset), offset, 1),
            (radial(d, inner_center, inner - offset), inner - offset, 0),
            (shifted(d, d, a), offset, 1),
            (shifted(a, d, a), 0, 0),
            (start, offset, 1)):
        points.extend(arc_points(points[-1], end, radius, 0, sweep) if radius else [end])
    return points


def circle(draw, element, fill):
    x, y, r = [float(element.attrib[key]) for key in ("cx", "cy", "r")]
    draw.ellipse(tuple(value * SCALE for value in (x - r, y - r, x + r, y + r)), fill=fill)


def rasterize():
    source = ET.parse(ICON_DIR / "reelvox-app-icon.svg").getroot()
    assert source.attrib["viewBox"] == "0 0 64 64"
    tile = source.find("svg:rect", NS).attrib
    image = Image.new("RGBA", (RASTER_SIZE, RASTER_SIZE))
    draw = ImageDraw.Draw(image)
    x, y, width, height, radius, stroke = [float(tile[key]) for key in
                                         ("x", "y", "width", "height", "rx", "stroke-width")]
    for inset, fill in ((-stroke / 2, tile["stroke"]), (stroke / 2, tile["fill"])):
        draw.rounded_rectangle(
            tuple(value * SCALE for value in (x + inset, y + inset,
                                               x + width - inset, y + height - inset)),
            radius=(radius - inset) * SCALE, fill=fill)

    for disc in source.findall("svg:circle", NS):
        mask = Image.new("L", image.size)
        mask_draw = ImageDraw.Draw(mask)
        circle(mask_draw, disc, 255)
        mask_id = disc.attrib["mask"][5:-1]
        cutouts = source.find(f"svg:defs/svg:mask[@id='{mask_id}']", NS)
        for cutout in cutouts:
            kind = cutout.tag.rsplit("}", 1)[-1]
            if kind == "circle":
                circle(mask_draw, cutout, 0)
            elif kind == "path":
                points = expanded_sector(cutout.attrib["d"],
                                         float(cutout.attrib["stroke-width"]) / 2)
                angle, cx, cy = [float(n) for n in re.findall(
                    r"-?\d+(?:\.\d+)?", cutout.get("transform", "rotate(0 32 32)"))]
                sine, cosine = math.sin(math.radians(angle)), math.cos(math.radians(angle))

                def transform(point):
                    dx, dy = point[0] - cx, point[1] - cy
                    return ((cx + dx * cosine - dy * sine) * SCALE,
                            (cy + dx * sine + dy * cosine) * SCALE)

                points = [transform(point) for point in points]
                mask_draw.polygon(points, fill=0)
            else:
                assert kind == "rect", f"unsupported mask element: {kind}"
        image.paste(disc.attrib["fill"], (0, 0, *image.size), mask)
    return image


def verify_png(path, expected_size):
    with Image.open(path) as image:
        assert image.size == (expected_size, expected_size) and image.mode == "RGBA"
        assert image.getchannel("A").getextrema() == (0, 255)
        assert image.getpixel((0, 0))[3] == 0
        colors = image.getcolors(image.width * image.height)
        assert len(colors) > 20, "icon must have non-blank, antialiased geometry"
        for color in ((28, 28, 32, 255), (245, 245, 247, 255), (240, 125, 79, 255)):
            assert any(max(abs(a - b) for a, b in zip(pixel, color)) <= 10
                       for _, pixel in colors), f"missing brand color {color}"


def macos_padded(master):
    """Center the full-bleed master on a transparent Apple HIG grid (~824/1024) with drop shadow."""
    scale_ratio = 824 / 1024
    art_size = round(RASTER_SIZE * scale_ratio)  # 3296 on 4096 canvas
    inset = (RASTER_SIZE - art_size) // 2        # 400px margin per side

    scaled = master.resize((art_size, art_size), Image.Resampling.LANCZOS)
    canvas = Image.new("RGBA", (RASTER_SIZE, RASTER_SIZE), (0, 0, 0, 0))

    # Subtle downward drop shadow from the squircle alpha mask (radius=64, dy=48 at 4096px)
    shadow_alpha = scaled.getchannel("A").point(lambda a: round(a * 0.26))
    shadow_layer = Image.new("RGBA", (RASTER_SIZE, RASTER_SIZE), (0, 0, 0, 0))
    shadow_mask = Image.new("RGBA", (art_size, art_size), (0, 0, 0, 255))
    shadow_mask.putalpha(shadow_alpha)
    shadow_layer.paste(shadow_mask, (inset, inset + 48))
    shadow_layer = shadow_layer.filter(ImageFilter.GaussianBlur(radius=64))

    canvas.alpha_composite(shadow_layer)
    canvas.alpha_composite(scaled, dest=(inset, inset))
    return canvas


def main():
    master = rasterize()
    mac_master = macos_padded(master)

    def resized(size):
        return master.resize((size, size), Image.Resampling.LANCZOS)

    def macos_resized(size):
        return mac_master.resize((size, size), Image.Resampling.LANCZOS)

    for name, size in (("icon.png", 512), ("32x32.png", 32),
                       ("128x128.png", 128), ("128x128@2x.png", 256)):
        path = ICON_DIR / name
        resized(size).save(path)
        verify_png(path, size)
    resized(512).save(ICON_DIR / "icon.ico", sizes=[(size, size) for size in ICO_SIZES])
    with Image.open(ICON_DIR / "icon.ico") as icon:
        assert icon.ico.sizes() == {(size, size) for size in ICO_SIZES}
    with tempfile.TemporaryDirectory(prefix="reelvox-icons-") as temporary:
        iconset = Path(temporary) / "reelvox.iconset"
        iconset.mkdir()
        for size in (16, 32, 128, 256, 512):
            for scale, suffix in ((1, ""), (2, "@2x")):
                macos_resized(size * scale).save(iconset / f"icon_{size}x{size}{suffix}.png")
        result = subprocess.run(["/usr/bin/iconutil", "-c", "icns", str(iconset),
                                 "-o", str(ICON_DIR / "icon.icns")], capture_output=True)
        if result.returncode:
            # Sandboxed macOS can reject even an unchanged iconutil round trip.
            print("iconutil rejected ICNS encoding; using Pillow and verifying with iconutil.",
                  file=sys.stderr)
            macos_resized(1024).save(ICON_DIR / "icon.icns", append_images=[
                macos_resized(size) for size in (32, 64, 128, 256, 512, 1024)])
        subprocess.run(["/usr/bin/iconutil", "-c", "iconset", str(ICON_DIR / "icon.icns"),
                        "-o", str(Path(temporary) / "verified.iconset")], check=True)
    assert (ICON_DIR / "icon.icns").read_bytes()[:4] == b"icns"
    print("Generated and verified 4 RGBA PNGs, 7-resolution ICO, and macOS ICNS.")


if __name__ == "__main__":
    main()
