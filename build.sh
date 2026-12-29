#!/bin/zsh
# Builds, on a Mac:
#   dist/sidekid-pc.exe   for the pc of the child
#   dist/Sidekid.app      for a parent with a Mac
#   dist/Sidekid.exe      for a parent with a Windows pc
#
# With `./build.sh release` also the ready-made downloads in dist/download. Those do not contain the codec for the
# picture but fetch it from Cisco (see codec/src/lib.rs), and the Mac app then also works on a Mac with Intel.
#
# Once:  brew install mingw-w64 nasm
#        rustup target add x86_64-pc-windows-gnu    (for a release also x86_64-apple-darwin aarch64-apple-darwin)
#
# The pc only accepts updates signed with the key it was built with. The first build makes such a key for you in
# ~/.config/sidekid/key. Keep it: without it you have to install the next version on the pc by hand.
# Next to it comes key.p12, with which the Mac app is signed (see tools/sign-mac.sh).
# Another place? SIDEKID_KEY=/path/to/key ./build.sh
set -e
cd "${0:A:h}"
export MACOSX_DEPLOYMENT_TARGET=13.0
# The number of this version; a pc only accepts a higher one.
export SIDEKID_BUILD=${SIDEKID_BUILD:-$(date +%s)}
key=${SIDEKID_KEY:-$HOME/.config/sidekid/key}
target=${CARGO_TARGET_DIR:-$PWD/target}
unset CARGO_TARGET_DIR
macs=($(rustc -vV | sed -n 's/^host: //p')) from=(--features source)
[ "$1" = release ] && macs=(aarch64-apple-darwin x86_64-apple-darwin) from=(--no-default-features --features cisco)

for tool in cargo x86_64-w64-mingw32-g++ nasm; do
  command -v $tool >/dev/null || { echo "Missing: $tool. See the top of build.sh."; exit 1; }
done

cargo build -q --locked -p sidekid-sign --target-dir $target/sign
sign=$target/sign/debug/sidekid-sign
[ -e "$key" ] || { mkdir -p -m 700 "${key:h}"; $sign new-key "$key"; echo "Made a new key: $key"; }
# Two steps, because `export X=$(...)` would hide a failure.
SIDEKID_PUBLIC_KEY=$($sign public-key "$key")
export SIDEKID_PUBLIC_KEY

# The C++ code of the video codec has to be inside the .exe.
export CXXSTDLIB_x86_64_pc_windows_gnu=static=stdc++
stdcpp=$(dirname "$(x86_64-w64-mingw32-g++ -print-file-name=libstdc++.a)")
# Otherwise the paths of your computer, with your name in them, end up in the programs.
hide=("--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo" "--remap-path-prefix=$PWD=sidekid")
windows=(-L "native=$stdcpp" -C link-arg=-static $hide)
# Joined by a sign that no path contains, because a folder can have a space in its name.
windows=${(pj:\x1f:)windows} hide=${(pj:\x1f:)hide}

build() { CARGO_ENCODED_RUSTFLAGS=$1 cargo build --release --locked "${@:2}" }
for_windows=(--target x86_64-pc-windows-gnu --target-dir "$target/win")
exes=$target/win/x86_64-pc-windows-gnu/release

# First the program for the pc of the child, because it travels along in the app of the parent, signed.
build $windows -p sidekid-pc $from $for_windows
exe=$exes/sidekid-pc.exe
$sign sign "$key" $SIDEKID_BUILD $exe $target/update.bin
export SIDEKID_CHILD_APP=$target/update.bin
export SIDEKID_LICENCES=$target/licences.txt
python3 tools/licenses.py ${1:+--cisco} > $SIDEKID_LICENCES
# Each its own folder, so they can build side by side.
build $windows -p sidekid-parent $from $for_windows & pc=$!
build $hide -p sidekid-parent $from --target=$^macs --target-dir "$target/mac" & mac=$!
wait $pc; wait $mac

# If an .exe needs something that Windows does not have, it will not start.
strange=$(for one in $exe $exes/Sidekid.exe; do x86_64-w64-mingw32-objdump -p $one; done | sed -n 's/.*DLL Name: //p' | grep -iE '^lib|gcc|stdc|pthread' || true)
[ -z "$strange" ] || { echo "The .exe still needs: $strange"; exit 1; }

app="dist/Sidekid.app"
rm -rf dist
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" $target/icon.iconset
cp $exe $exes/Sidekid.exe dist/
lipo -create $target/mac/$^macs/release/Sidekid -output "$app/Contents/MacOS/Sidekid"
cp parent/package/Info.plist "$app/Contents/"
cp LICENSE NOTICE.md TRADEMARKS.md "$app/Contents/Resources/"
cp $SIDEKID_LICENCES "$app/Contents/Resources/THIRD_PARTY_LICENSES.txt"
cp $target/update.bin "$app/Contents/Resources/"
python3 parent/package/icon.py $target/icon.png
for n in 16 32 128 256; do
  sips -z $n $n $target/icon.png --out $target/icon.iconset/icon_${n}x$n.png >/dev/null
  sips -z $((n*2)) $((n*2)) $target/icon.png --out $target/icon.iconset/icon_${n}x$n@2x.png >/dev/null
done
iconutil -c icns $target/icon.iconset -o "$app/Contents/Resources/icon.icns"
tools/sign-mac.sh "$app" "$key.p12"

if [ "$1" = release ]; then
  # Names that tell a parent which one to take.
  rm -rf $target/dmg
  mkdir -p dist/download $target/dmg
  cp $exe dist/download/Sidekid-for-your-child.exe
  cp $exes/Sidekid.exe dist/download/Sidekid-for-parents-Windows.exe
  cp $SIDEKID_LICENCES dist/download/THIRD_PARTY_LICENSES.txt
  ditto "$app" $target/dmg/Sidekid.app
  ln -s /Applications $target/dmg/Applications
  hdiutil create -quiet -ov -volname Sidekid -srcfolder $target/dmg -format UDZO dist/download/Sidekid-for-parents-Mac.dmg
  # Is it really in there?
  seen=$(mktemp -d)
  hdiutil attach -quiet -readonly -nobrowse -mountpoint $seen dist/download/Sidekid-for-parents-Mac.dmg
  codesign --verify --strict $seen/Sidekid.app
  hdiutil detach -quiet $seen
  (cd dist/download && shasum -a 256 *.exe *.dmg > SHA256SUMS.txt)
  ls -l dist/download
fi
ls -l dist
