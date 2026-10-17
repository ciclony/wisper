"""Copia da libopus oficial só o que o Wisper compila (sem dnn, testes e SIMD).
Uso: python vendor_opus.py <pasta opus-x.y.z extraída> <destino>"""
import glob
import os
import re
import shutil
import sys

src, dst = sys.argv[1], os.path.abspath(sys.argv[2])
os.chdir(src)


def lst(mk, var):
    text = open(mk).read().replace("\\\n", " ")
    m = re.search(r"^" + var + r" =(.*)$", text, re.M)
    return m.group(1).split()


files = (
    lst("celt_sources.mk", "CELT_SOURCES")
    + lst("silk_sources.mk", "SILK_SOURCES")
    + lst("silk_sources.mk", "SILK_SOURCES_FLOAT")
    + lst("opus_sources.mk", "OPUS_SOURCES")
    + lst("opus_sources.mk", "OPUS_SOURCES_FLOAT")
)
headers = [h for d in ["celt", "silk", "silk/float", "src", "include"] for h in glob.glob(d + "/*.h")]
extra = ["COPYING", "AUTHORS", "package_version", "celt_sources.mk", "silk_sources.mk", "opus_sources.mk"]
for f in files + headers + extra:
    target = os.path.join(dst, f)
    os.makedirs(os.path.dirname(target) or dst, exist_ok=True)
    shutil.copy(f, target)
print(len(files), "fontes,", len(headers), "cabeçalhos")
