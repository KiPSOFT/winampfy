"""Generate Winampfy's original, distributable classic-format starter art."""
from pathlib import Path
import struct
import zlib
import zipfile

ASSETS = Path(__file__).resolve().parents[1] / "assets"
BASE, EDGE, SHADOW = 0x26343b, 0x53717b, 0x0d181d
TEXT, ACCENT, SCREEN = 0xa4d4cb, 0x52f6bd, 0x0a1919

class Sheet:
    def __init__(self, w, h, bg=BASE):
        self.w, self.h = w, h
        self.pixels = [bg] * (w * h)

    def rect(self, x, y, w, h, color):
        for yy in range(max(0, y), min(self.h, y + h)):
            for xx in range(max(0, x), min(self.w, x + w)):
                self.pixels[yy * self.w + xx] = color

    def button(self, x, y, w, h, inset=False):
        self.rect(x, y, w, h, SHADOW if inset else EDGE)
        self.rect(x + 1, y + 1, w - 2, h - 2, SCREEN if inset else BASE)
        self.rect(x + 1, y + h - 1, w - 1, 1, EDGE if inset else SHADOW)
        self.rect(x + w - 1, y + 1, 1, h - 2, EDGE if inset else SHADOW)

    def bmp(self):
        rows = bytearray()
        for y in reversed(range(self.h)):
            for rgb in self.pixels[y*self.w:(y+1)*self.w]:
                rows.extend((rgb & 255, rgb >> 8 & 255, rgb >> 16 & 255))
            rows.extend(b"\x00" * (-self.w*3 % 4))
        return (b"BM" + struct.pack("<IHHI", 54+len(rows), 0, 0, 54)
                + struct.pack("<IiiHHIIiiII",40,self.w,self.h,1,24,0,len(rows),2835,2835,0,0) + rows)

main = Sheet(275,116); main.button(0,0,275,116)
for rect in [(22,24,82,38),(109,23,158,15),(16,72,248,10)]: main.button(*rect, True)
title = Sheet(312,43,SHADOW)
for y in (0,15):
    title.button(27,y,275,14)
    title.rect(42,y+5,225,2,ACCENT if y==0 else EDGE)
for x in (0,9,18): title.button(x,0,9,9)
title.rect(20,3,5,1,TEXT); title.rect(20,5,5,1,TEXT)
controls = Sheet(136,18)
for x,w in [(0,23),(23,23),(46,23),(69,23),(92,22),(114,22)]: controls.button(x,0,w,18)
for x in range(6):
    h=max(1,x)
    controls.rect(33-x,9-h//2,1,h,TEXT)
controls.rect(54,5,3,8,TEXT); controls.rect(59,5,3,8,TEXT)
controls.rect(76,5,8,8,TEXT)
controls.rect(6,5,1,8,TEXT); controls.rect(105,5,1,8,TEXT)
controls.rect(119,11,10,1,TEXT)
list_art = Sheet(276,110)
for y in (0,21):
    for x,w in [(0,25),(26,100),(127,25),(153,25)]: list_art.button(x,y,w,20)
    list_art.rect(29,y+9,95,2,ACCENT if y==0 else EDGE)
for x,w in [(0,12),(31,20)]: list_art.button(x,42,w,29)
list_art.button(52,53,8,18); list_art.button(61,53,8,18,True)
for x,y,w,h in [(0,72,125,38),(126,72,150,38),(179,0,25,38)]: list_art.button(x,y,w,h)
eq = Sheet(275,314); eq.button(0,0,275,116); eq.button(0,134,275,14)
eq.button(0,149,275,14); eq.button(0,294,113,19,True); eq.rect(115,303,1,1,ACCENT)
for i in range(14):
    for y in (164,229): eq.button(13+15*i,y,14,63,True)
eq.button(0,164,11,11); eq.button(224,164,44,12)
for x,w in [(10,26),(69,26),(36,32),(95,32)]: eq.button(x,119,w,12)
nums = Sheet(90,13,SCREEN)
segments=[(2,1,5,1),(7,2,1,4),(7,7,1,4),(2,11,5,1),(1,7,1,4),(1,2,1,4),(2,6,5,1)]
for i,digits in enumerate(["012345","12","01643","01236","1256","05623","056234","012","0123456","012356"]):
    for j in digits:
        x,y,w,h=segments[int(j)]; nums.rect(i*9+x,y,w,h,ACCENT)
text = Sheet(150,18,SCREEN)
# 3×5 block glyphs inside the format's 5×6 cells.
alphabet = ["25755","65656","34443","65556","74647","74644","34553","55755","72227",
"11152","55655","44447","57755","57775","25552","65644","25573","65655","34216",
"72222","55557","55552","55575","55255","55222","71247"]
rows=[("ABCDEFGHIJKLMNOPQRSTUVWXYZ",alphabet),
("0123456789 .:()-'!_+\\/[]^&%,=$",
 ["75557","26227","71747","71717","55711","74717","74757","71111","75757","75717",
 "00000","00002","02020","24442","21112","00700","22000","22202","00007","02720",
 "44211","11244","64446","31113","25000","25257","51045","00024","07070","27272"]),
 ("ÅÖÄ?*",["25755","25552","25755","61202","05250"])]
for row,(_, glyphs) in enumerate(rows):
    for col,glyph in enumerate(glyphs):
        for yy,bits in enumerate(glyph):
            for xx in range(3):
                if int(bits)&(4>>xx): text.rect(col*5+xx+1,row*6+yy,1,1,ACCENT)
pos=Sheet(277,10); pos.button(0,0,248,10,True); pos.button(248,0,29,10)
volume=Sheet(68,433)
for i in range(28):
    volume.button(0,i*15,68,13,True)
    volume.rect(3,i*15+5,2+i*2,3,ACCENT)
volume.button(15,422,14,11)
toggle=Sheet(75,85)
for x,y,w,h in [(28,0,47,15),(0,0,28,15),(28,30,47,15),(0,30,28,15),
                (0,61,23,12),(23,61,23,12),(0,73,23,12),(23,73,23,12)]:
    toggle.button(x,y,w,h)
    toggle.rect(x+3,y+5,4,3,ACCENT if y in (30,73) else EDGE)
indicator=Sheet(27,9,SCREEN)
for x,color in [(0,ACCENT),(9,TEXT),(18,EDGE)]: indicator.rect(x+3,2,3,5,color)
sheets={"MAIN":main,"TITLEBAR":title,"CBUTTONS":controls,"PLEDIT":list_art,"EQMAIN":eq,
        "NUMBERS":nums,"TEXT":text,"POSBAR":pos,"VOLUME":volume,"SHUFREP":toggle,"PLAYPAUS":indicator}
ASSETS.mkdir(exist_ok=True)
with zipfile.ZipFile(ASSETS/"Starter.wsz","w") as skin:
    for name,data in sorted({**{k+".BMP":v.bmp() for k,v in sheets.items()},
      "PLEDIT.TXT":b"[Text]\nNormal=#a4d4cb\nCurrent=#52f6bd\nNormalBG=#0a1919\nSelectedBG=#26343b\nFont=Arial\n"}.items()):
        item = zipfile.ZipInfo(name)
        item.create_system = 3
        item.external_attr = 0o100644 << 16
        skin.writestr(item, data, compress_type=zipfile.ZIP_STORED)
# A small original green meter icon, distinct from Winamp's proprietary mark.
pixels=bytearray()
for y in range(32):
    pixels.append(0)
    for x in range(32):
        col = (82,246,189,255) if any(x0<=x<x0+4 and 25-height<=y<25 for x0,height in [(5,9),(11,16),(17,12),(23,20)]) else ((19,35,41,255) if 2<=x<30 and 2<=y<30 else (0,0,0,0))
        pixels.extend(col)
def chunk(kind,data):
    return struct.pack(">I",len(data))+kind+data+struct.pack(">I",zlib.crc32(kind+data)&0xffffffff)
(ASSETS/"winampfy-mark.png").write_bytes(b"\x89PNG\r\n\x1a\n"+chunk(b"IHDR",struct.pack(">2I5B",32,32,8,6,0,0,0))+chunk(b"IDAT",zlib.compress(pixels, 0))+chunk(b"IEND",b""))
