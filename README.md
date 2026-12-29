![Boussole, la touche Windows trouve enfin quelque chose](docs/banniere.png)

Appuie sur la touche Windows, tape deux ou trois mots, et Boussole retrouve l'onglet, le programme ou le fichier que tu cherches. Tout se passe sur ton PC, rien n'est envoyé ailleurs.

**[Télécharger pour PC classique (Intel ou AMD)](https://github.com/MJDATA17/boussole/releases/latest/download/Boussole-Installation-x64.exe)** · **[Télécharger pour PC ARM](https://github.com/MJDATA17/boussole/releases/latest/download/Boussole-Installation-ARM64.exe)**

![Une facture trouvée, avec sa première page à droite](docs/apercu-pdf.png)

## Ce qu'elle trouve

- **Les onglets** ouverts dans Chrome, Edge ou Firefox, avec le logo du site.
- **Les fenêtres, les programmes et les réglages** de Windows.
- **Les fichiers** du PC et des bibliothèques SharePoint synchronisées, par leur nom.
- **Le texte des documents**, si tu l'actives : c'est coupé au départ.

Sur un PC de bureau récent avec 1,5 million de fichiers, une recherche courante prend environ 5 millisecondes.

## Voir avant d'ouvrir

L'aperçu montre les images, les vidéos, la première page des PDF, le début des documents Office et des textes, et le contenu des dossiers. Un fichier SharePoint qui n'est pas sur le PC n'est jamais téléchargé pour ça.

![Le mode sombre, avec une recette en aperçu](docs/mode-sombre.png)

Boussole suit le thème clair ou sombre de Windows. Quand il y a beaucoup de résultats, « Voir plus » ouvre la liste complète.

![La liste complète des résultats](docs/liste-complete.png)

## Installer

![L'installateur, avec la case Lancer au démarrage de Windows](docs/installation.png)

1. Télécharge la version de ton PC et ouvre-la.
2. Garde la case « Lancer au démarrage de Windows » si tu veux Boussole tous les jours.
3. Appuie sur la touche Windows et tape.

Il faut Windows 10 ou 11 en 64 bits. Aucun droit d'administrateur n'est demandé.

Le programme n'est pas encore signé : Windows peut afficher un avertissement au premier lancement, et Smart App Control peut le bloquer. La version ARM se compile, mais n'a pas encore été essayée sur un vrai PC ARM.

Pour la retirer : Paramètres, Applications, Boussole, Désinstaller.

## Utiliser

| Touche | Effet |
| --- | --- |
| Windows | Ouvrir ou fermer la barre |
| Entrée | Ouvrir |
| Ctrl + Entrée | Voir le fichier dans son dossier |
| Tab | Passer du PC à SharePoint |
| Échap | Effacer, puis fermer |

- Les raccourcis comme Windows + R ou Windows + E marchent toujours.
- Mots utiles dans une recherche : `pdf`, `word`, `excel`, `photo`, `dossier`, `aujourd'hui`, `hier`, `semaine`, `mois`.
- L'icône près de l'horloge, au clic droit, permet de réindexer, d'activer la recherche dans le texte, de démarrer avec Windows ou de quitter.
- L'index se range dans un dossier `data` à côté du programme s'il existe, sinon dans `%LOCALAPPDATA%\Boussole`.

Pour un script, `boussole.exe --cherche "facture pdf" --max 30` répond en JSON. Ajouter `--sharepoint` pour chercher dans SharePoint.

## Compiler

Il faut Windows 10 ou 11, [Rust](https://rustup.rs) et les outils C++ de Visual Studio avec le SDK Windows.

```
cargo build --release
cargo test
```

Pour un PC ARM, ajouter `--target aarch64-pc-windows-msvc`. Pour fabriquer les deux installateurs : `installeur\fabriquer.ps1`.

## Crédits

Un produit MJ DATA. La police [Geist](https://github.com/vercel/geist-font) est fournie sous licence SIL OFL, voir `polices/LICENSE-Geist-OFL.txt`.
