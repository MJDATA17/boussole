# Icône de Boussole : l'aiguille MJ DATA (encre, turquoise, papier). Chaque taille est dessinée pour elle-même.
from PIL import Image, ImageDraw
ENCRE, TURQUOISE, PAPIER = "#1E2124", "#03BFA6", "#F6F4EF"
def dessin(n):
    s = 64 * 16; k = 16; im = Image.new("RGBA", (s, s)); d = ImageDraw.Draw(im); petit = n <= 24
    p = lambda *v: [(x * k, y * k) for x, y in v]
    # le filet clair garde l'icône visible sur une barre des tâches sombre
    d.rounded_rectangle((0, 0, s - 1, s - 1), 14 * k, fill="#4A5056"); b = int((3 if petit else 1.4) * k)
    d.rounded_rectangle((b, b, s - 1 - b, s - 1 - b), 14 * k - b, fill=ENCRE)
    o, w = (9, 9.5) if petit else (12, 8.5)
    d.polygon(p((64 - o, o), (32 - w, 32 - w), (32 + w, 32 + w)), fill=TURQUOISE)
    d.polygon(p((o, 64 - o), (32 - w, 32 - w), (32 + w, 32 + w)), fill=PAPIER)
    if not petit: d.rounded_rectangle((28 * k, 28 * k, 36 * k, 36 * k), 2.2 * k, fill=ENCRE)
    return im.resize((n, n), Image.LANCZOS)
T = (16, 20, 24, 32, 40, 48, 64, 128, 256)
if __name__ == "__main__":
    im = [dessin(n) for n in T]; im[-1].save("boussole.ico", sizes=[(n, n) for n in T], append_images=im[:-1])
