# Livechat Overlay

Application de bureau Windows x64 pour afficher les messages et médias envoyés par vos amis sur Discord. La fenêtre transparente reste au premier plan sur l’écran principal. Seule la croix à côté du pseudo intercepte les clics.

## Lancer l’application

1. Lancez `livechat-overlay.exe`. Une icône apparaît dans la zone de notification.
2. Double-cliquez sur cette icône ou appuyez sur **Ctrl + Alt + O**. Le voyant indique si le bot est connecté.
3. Cliquez sur **Afficher un message de test** pour vérifier la position et la taille, même sans bot. Le test remplace le contenu en cours pendant dix secondes.

La fermeture de la configuration laisse l’overlay actif. Pour arrêter le contenu, cliquez sur la croix ou appuyez sur **Ctrl + Alt + X**. Pour fermer l’application, faites un clic droit sur l’icône et choisissez **Quitter**.

Le portable utilise le [runtime Microsoft Edge WebView2](https://developer.microsoft.com/microsoft-edge/webview2/). Si le runtime manque, installez la version Evergreen. L’exécutable produit localement n’est pas signé. Il ne nécessite ni Node.js ni Electron.

### Passage depuis la version Electron

Fermez l’ancienne version avant de lancer celle-ci, sinon les deux clients peuvent recevoir le même message et se disputer les raccourcis. Les réglages existants sont relus dans `%APPDATA%\livechat-overlay\settings.json`. Les changements s’appliquent en direct et sont enregistrés après une courte pause. Un fichier JSON illisible est préservé. En cas d’erreur persistante, sauvegardez ce fichier et corrigez-le ou renommez-le, application fermée.

Le lancement à l’ouverture de session devient facultatif. Placez le portable dans son dossier définitif avant de cocher l’option. Elle associe l’entrée Windows `livechat-overlay` à cet exécutable. Si l’ancienne version utilise une autre entrée de démarrage, désactivez-la dans Windows. La remise à zéro de l’affichage et du son ne modifie pas le démarrage.

### Raccourcis

| Combinaison | Action |
|---|---|
| Ctrl + Alt + O | Ouvrir la configuration |
| Ctrl + Alt + P | Parcourir les quatre coins, dans le sens horaire |
| Ctrl + Alt + ↑ / ↓ | Modifier la taille de 10 points, entre 30 et 150 % |
| Ctrl + Alt + → / ← | Modifier le volume de 10 points, entre 0 et 100 % |
| Ctrl + Alt + X | Arrêter et masquer le contenu en cours |

Le menu de l’icône propose les mêmes commandes et signale les raccourcis déjà pris. Les valeurs par défaut sont un volume de 100 %, une taille de 70 %, le coin supérieur droit et le format YouTube automatique.

## Discord et médias

Dans un salon où le [bot Livechat](https://github.com/Martin2Constant/livechat/blob/main/index.js) est présent, envoyez par exemple `!livechat Bonjour les amis`, `!livechat https://youtu.be/M7lc1UVf-VE?t=30 Regarde ça` ou joignez un fichier à `!livechat Voici la vidéo`. Le bot sélectionne la première pièce jointe. En son absence, il place le premier mot dans `url`. Le client reconstitue le texte lorsque ce mot est du texte ordinaire.

Le client écoute `wss://livechat-bot-0m01.onrender.com`. Le serveur diffuse un objet JSON à chaque client connecté.

```json
{
  "type": "play_media",
  "url": "https://example.org/clip.mp4",
  "text": "Regarde ça",
  "author": "Alice",
  "avatar": "https://example.org/avatar.png"
}
```

**Confidentialité.** Le code du bot diffuse les messages à tous ses clients WebSocket sans authentification ni séparation par salon. Évitez les contenus privés. Les médias et avatars sont chargés depuis leurs hébergeurs. La résolution des liens Twitter/X consulte vxTwitter ou FxTwitter et celle des liens TikTok consulte TikWM. Instagram est chargé dans une vue privée et muette, détruite après la recherche du média.

- Un nouveau message remplace le précédent. Les textes, images et GIF restent dix secondes. Les vidéos disparaissent à la fin de la lecture. Pour un direct, utilisez le raccourci d’arrêt.
- Les liens YouTube `watch`, `youtu.be`, `shorts`, `live`, `v` et `embed` acceptent notamment `t=1m30s` et `start=90`. Un lien YouTube dans le texte est aussi reconnu en l’absence d’URL média. En mode automatique, les Shorts utilisent le format 9:16 et les autres liens le 16:9. Le changement de format conserve la lecture et une taille minimale de 200 × 200 pixels.
- Le lecteur officiel utilise le [mode de confidentialité avancé de YouTube](https://support.google.com/youtube/answer/171780?hl=fr) via `www.youtube-nocookie.com`. YouTube peut toujours refuser l’intégration ou demander une connexion. La fenêtre laisse passer les clics et ne permet pas de répondre à cette demande. La désactivation des sous-titres dépend des fonctions disponibles dans le lecteur.
- Les codecs et les plateformes externes peuvent limiter la lecture. Après un échec ou un chargement trop long, une erreur s’affiche brièvement. La résolution reprend normalement au prochain message.

## Compilation

Utilisez Rust stable avec la cible `x86_64-pc-windows-msvc`, les outils de compilation Visual C++ et le SDK Windows.

```powershell
cargo run --locked
cargo build --release --locked
```

Le binaire est généré dans `target\release\livechat-overlay.exe`. La configuration Cargo lie le runtime C de façon statique pour Windows x64. Le cache WebView2 est distinct des réglages et se trouve dans `%LOCALAPPDATA%\livechat-overlay\WebView2`.

Rust gère Win32, les raccourcis, la zone de notification, la connexion au bot, les réglages, la résolution des liens et le cycle de vie des médias. Les fichiers de `ui/` sont incorporés à l’exécutable. WebView2 affiche le HTML et les deux adaptateurs JavaScript relient le DOM et l’API du lecteur aux commandes Rust. Une origine virtuelle interceptée en mémoire fournit le contexte du lecteur sans ouvrir de serveur HTTP local. Seules les demandes vidéo vers `video.twimg.com` reçoivent un en-tête `Referer` vide.

## Vérifications

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

Les tests par défaut utilisent un faux bot local et des données de test. Les contrôles suivants nécessitent un bureau Windows interactif ou un accès réseau. Lancez-les séparément. Ils laissent les réglages réels et le démarrage Windows intacts.

```powershell
cargo test --locked desktop_smoke -- --ignored
cargo test --locked tray_smoke -- --ignored
cargo test --locked twitter_playback -- --ignored
cargo test --locked youtube_playback -- --ignored
cargo test --locked tiktok_playback -- --ignored
cargo test --locked instagram_playback -- --ignored
cargo test --locked production_bot -- --ignored
```

Le premier test vérifie notamment la transparence, le passage des clics, les quatre positions, la sauvegarde, une image et un lecteur YouTube simulé. Il produit `target\test-profile\configuration.png`. Le deuxième crée brièvement l’icône et tente d’enregistrer les sept raccourcis. Fermez toute autre instance pour éviter les conflits.

Les quatre tests de lecture chargent des vidéos publiques avec le son coupé dans un profil WebView2 isolé. Ils vérifient que le temps de lecture progresse après le passage du volume à 90 %. Pour changer de vidéo, utilisez la variable d’environnement correspondante (`TWITTER_URL`, `YOUTUBE_URL`, `TIKTOK_URL` ou `INSTAGRAM_URL`). Un refus de lecture du service fait échouer le test.

Seul `production_bot` contacte le bot réel. Il vérifie la connexion sécurisée, la réponse au ping WebSocket et la fermeture du canal, sans envoyer de message au salon Discord. Pour lancer tous les tests en série, utilisez `cargo test --release --locked -- --include-ignored --test-threads=1`.
