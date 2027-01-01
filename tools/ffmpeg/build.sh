#!/bin/sh
# Minimal FFmpeg for RePlay: hardware encoders, the codecs the editor opens, and nothing else.
# LGPL 2.1+, shared libraries, no patches. Started by build.ps1, which downloads the sources.
# Usage: build.sh <tools dir> <jobs>
set -e
T="$1"; J="${2:-3}"
OUT="$T/out"; W="$T/work"
mkdir -p "$OUT/lib/pkgconfig" "$OUT/include" "$W/vpl"

# --- NVIDIA and AMD: headers only, the driver brings the code
cp -r "$T/nvh/include/ffnvcodec" "$OUT/include/"
mkdir -p "$OUT/include/AMF"
if [ -d "$T/amf/AMF" ]; then cp -r "$T/amf/AMF/." "$OUT/include/AMF/"; fi
cat > "$OUT/lib/pkgconfig/ffnvcodec.pc" <<EOF
prefix=$OUT
includedir=\${prefix}/include
Name: ffnvcodec
Description: NVIDIA codec headers
Version: 12.1.14.0
Cflags: -I\${includedir}
EOF

# --- Intel: the oneVPL dispatcher as a static library
if [ ! -f "$OUT/lib/libvpl.a" ]; then
  cp -r "$T/vpl/api/vpl" "$OUT/include/"
  S="$T/vpl/libvpl/src"
  for f in "$S"/*.cpp "$S"/windows/*.cpp "$S"/mfx_config_interface/*.cpp; do
    o="$W/vpl/$(basename "$f" .cpp).o"
    echo "$o: $f
	g++ -O2 -std=c++17 -w -DNDEBUG -DONEVPL_EXPERIMENTAL -D_WIN32_WINNT=0x0A00 -DUNICODE -D_UNICODE -DMFX_DISPATCHER_LOG=0 -I$T/vpl/api -I$T/vpl/libvpl -I$T/vpl/libvpl/src -c $f -o $o"
  done > "$W/vpl/Makefile.rules"
  { printf 'all:'; for f in "$S"/*.cpp "$S"/windows/*.cpp "$S"/mfx_config_interface/*.cpp; do printf ' %s' "$W/vpl/$(basename "$f" .cpp).o"; done; echo; cat "$W/vpl/Makefile.rules"; } > "$W/vpl/Makefile"
  make -j"$J" -f "$W/vpl/Makefile"
  ar rcs "$OUT/lib/libvpl.a" "$W"/vpl/*.o
fi
cat > "$OUT/lib/pkgconfig/vpl.pc" <<EOF
prefix=$OUT
libdir=\${prefix}/lib
includedir=\${prefix}/include
Name: vpl
Description: oneVPL dispatcher
Version: 2.17
Libs: -L\${libdir} -lvpl -lstdc++ -lole32 -lgdi32 -luuid -ladvapi32
Cflags: -I\${includedir} -I\${includedir}/vpl
EOF

# --- FFmpeg
mkdir -p "$W/ff"; cd "$W/ff"
export PKG_CONFIG_PATH="$OUT/lib/pkgconfig"
if [ ! -f ffbuild/config.mak ]; then
  sh "$T/ffmpeg/configure" --prefix="$OUT" --target-os=mingw32 --arch=x86_64 --cc=gcc --cxx=g++ \
    --enable-shared --disable-static --disable-programs --disable-doc --disable-debug --disable-network \
    --disable-autodetect --disable-everything --disable-avdevice \
    --enable-w32threads --enable-d3d11va --enable-mediafoundation --enable-ffnvcodec --enable-nvenc --enable-amf --enable-libvpl \
    --enable-encoder=h264_nvenc,hevc_nvenc,av1_nvenc,h264_amf,hevc_amf,av1_amf,h264_qsv,hevc_qsv,av1_qsv,h264_mf,hevc_mf,av1_mf \
    --enable-encoder=aac,flac,pcm_s16le,pcm_s24le,pcm_f32le,gif,png,mjpeg \
    --enable-decoder=h264,hevc,av1,vp9,vp8,mpeg4,mjpeg,png,gif,aac,flac,opus,vorbis,mp3float,ac3,pcm_s16le,pcm_s24le,pcm_f32le,pcm_s16be \
    --enable-hwaccel=h264_d3d11va,h264_d3d11va2,hevc_d3d11va,hevc_d3d11va2,av1_d3d11va,av1_d3d11va2,vp9_d3d11va,vp9_d3d11va2 \
    --enable-muxer=mp4,mov,matroska,webm,gif,ipod,wav,flac,mpegts,null \
    --enable-demuxer=mov,matroska,gif,wav,flac,mp3,aac,ogg,mpegts,avi \
    --enable-parser=h264,hevc,av1,vp9,vp8,aac,opus,flac,mpegaudio,vorbis,png,mjpeg,mpeg4video,gif \
    --enable-bsf=h264_mp4toannexb,hevc_mp4toannexb,extract_extradata,h264_metadata,hevc_metadata,av1_metadata,av1_frame_merge,aac_adtstoasc,vp9_superframe,dump_extra,null \
    --enable-protocol=file \
    --enable-filter=buffer,buffersink,abuffer,abuffersink,scale,format,fps,split,palettegen,paletteuse,aformat,aresample,atempo,volume,amix,afade,alimiter,null,anull \
    --extra-cflags="-I$OUT/include" --extra-ldflags="-L$OUT/lib -static-libgcc"
fi
make -j"$J"
make install
for f in "$OUT"/bin/*.dll; do strip "$f"; done
ls -l "$OUT"/bin/*.dll
echo BUILD-OK
