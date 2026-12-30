# The guide

A small server that lets a phone outside the house find the PC of your child. It passes on closed packets at most and cannot
open them; see [SECURITY.md](../SECURITY.md#from-outside-the-house).

You need a server with Docker and a web address with https in front of it. Coolify takes care of the https by itself.

1. Make a token: `docker run --rm sidekid-guide new-token`. It gives a token and a fingerprint.
   Whoever knows the token may use your guide, so keep it to yourself. The fingerprint is for the server.
2. Start the guide with the fingerprint in `SIDEKID_GUIDE_TOKENS` ([compose.yaml](compose.yaml)). It listens on port 3340, and
   needs WebSockets. No other ports, no storage, no database.
3. In Sidekid on your computer, at home, go to **PC**, **Away from home**, and fill in your invitation: the address, a `#`,
   and the token. For example `https://guide.example.com#5f3a...`.
4. Open Sidekid on your phone within five minutes, at home. It shows six digits. Are they on your computer too? Then choose
   **Yes, let it in**. From then on it works outside as well. For the next phone, or when it took longer, choose
   **Add a phone** first.

## Letting the phone ring

If your child chooses **Call home** while Sidekid is closed on your phone, only Apple can wake it. For that the guide needs a
key of the Apple developer account that signed the app on your phone. So this is only for whoever builds that app themselves.
Without it everything else works.

1. On developer.apple.com, under **Certificates, Identifiers & Profiles**, **Keys**, make a key for **Apple Push Notifications
   service (APNs)**. If you can choose, limit it to this one app. You can download the `.p8` file only once.
2. Put this in `SIDEKID_GUIDE_APPLE`, as a secret: `team:key id:key`. The team and the key id have ten characters each, and
   the key is what is between the first and the last line of the file, as one long line.
3. Start the guide again. Its first line tells whether phones can ring.

Your app has its own bundle identifier at Apple, because each can only be used by one account. Put it in `phone/ios/project.yml`,
and in `APP` in [src/bell.rs](src/bell.rs) with `.voip` behind it.

## Later

A new version? Build and start it again, with the same fingerprint. The phones find it by themselves. Do update it when there is a
new version: everyone on the internet can knock on this.

Do you think someone else knows the token? Make a new one, and fill in the new invitation in Sidekid. Everyone from before is
out then, so add your phones again.
