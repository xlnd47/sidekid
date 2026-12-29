#!/bin/zsh
# Signs the Mac app:  tools/sign-mac.sh Sidekid.app certificate.p12
#
# macOS remembers what you allowed an app, such as the microphone, for whoever signed it. Without a certificate every new
# version is a stranger, and your child suddenly cannot hear you. So the first time this makes a certificate and every next
# version uses the same one. It costs nothing, and does not tell macOS who you are: the first time you open the app there
# is still a warning. Keep it as safe as the key for updates.
set -e
setopt extended_glob
app=$1 certificate=$2
work=$(mktemp -d)
chain=$work/sign.keychain
password=$(/usr/bin/openssl rand -hex 16)
# The keychains macOS looks in now, one per line between quotes.
before=(${(Q)${(f)"$(security list-keychains -d user)"}##[[:space:]]#})
clean_up() {
  security list-keychains -d user -s $before
  security delete-keychain $chain 2>/dev/null || true
  rm -rf $work
}
trap clean_up EXIT

if [ ! -e "$certificate" ]; then
  cat > $work/request <<'END'
[req]
distinguished_name = name
x509_extensions = use
prompt = no
[name]
CN = Sidekid
[use]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
END
  /usr/bin/openssl req -x509 -newkey rsa:3072 -nodes -days 10950 -config $work/request -keyout $work/key -out $work/cert 2>/dev/null
  # The password is no secret: the folder is only yours, like that of the key for updates.
  (umask 077 && /usr/bin/openssl pkcs12 -export -inkey $work/key -in $work/cert -name Sidekid -passout pass:sidekid -out "$certificate")
  echo "Made a certificate for the Mac app: $certificate"
fi

# In a keychain of its own, which is only in the list while signing: some versions of macOS do not find it otherwise.
/usr/bin/openssl pkcs12 -in "$certificate" -passin pass:sidekid -nokeys 2>/dev/null > $work/cert
finger=$(/usr/bin/openssl x509 -in $work/cert -noout -fingerprint -sha1 | sed 's/.*=//; s/://g')
security create-keychain -p $password $chain
security unlock-keychain -p $password $chain
security import "$certificate" -k $chain -P sidekid -T /usr/bin/codesign >/dev/null
security set-key-partition-list -S apple-tool:,apple: -s -k $password $chain >/dev/null
security list-keychains -d user -s $before $chain
codesign --force --sign $finger --keychain $chain --timestamp=none "$app"
codesign --verify --strict "$app"
# This is how macOS will recognise the next version.
codesign -d -r- "$app" 2>/dev/null | grep -qi "certificate leaf = H\"$finger\"" || { echo "The app is not tied to the certificate."; exit 1; }
