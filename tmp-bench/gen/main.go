package main

import (
	"image"
	"image/color"
	"image/jpeg"
	"image/png"
	"math/rand"
	"os"
)

// A 300 dpi Letter page: uneven paper, noise, and rows of glyph-like blobs.
func main() {
	const w, h = 2550, 3300
	rng := rand.New(rand.NewSource(1))
	var glyphs [40][24 * 16]bool
	for g := range glyphs {
		for s := 0; s < 5; s++ {
			x, y := rng.Intn(12), rng.Intn(18)
			vert := rng.Intn(2) == 0
			for i := 0; i < 10; i++ {
				for t := 0; t < 3; t++ {
					px, py := x+i, y+t
					if vert {
						px, py = x+t, y+i
					}
					if px < 16 && py < 24 {
						glyphs[g][py*16+px] = true
					}
				}
			}
		}
	}
	gray := image.NewGray(image.Rect(0, 0, w, h))
	rgb := image.NewRGBA(image.Rect(0, 0, w, h))
	for y := 0; y < h; y++ {
		for x := 0; x < w; x++ {
			gray.Pix[y*w+x] = uint8(235 - x*30/w - y*20/h + rng.Intn(9) - 4)
		}
	}
	for line := 200; line < h-200; line += 50 {
		x := 200
		for x < w-220 {
			n := 2 + rng.Intn(8)
			for c := 0; c < n && x < w-220; c++ {
				g := &glyphs[rng.Intn(40)]
				for dy := 0; dy < 24; dy++ {
					for dx := 0; dx < 16; dx++ {
						if g[dy*16+dx] {
							gray.Pix[(line+dy)*w+x+dx] = uint8(30 + rng.Intn(30))
						}
					}
				}
				x += 19
			}
			x += 16
		}
	}
	for y := 0; y < h; y++ {
		for x := 0; x < w; x++ {
			v := int(gray.Pix[y*w+x])
			rgb.SetRGBA(x, y, color.RGBA{uint8(v), uint8(v * 98 / 100), uint8(v * 93 / 100), 255})
		}
	}
	for name, img := range map[string]image.Image{"gray": gray, "rgb": rgb} {
		f, _ := os.Create("gen-scan-" + name + ".png")
		if err := png.Encode(f, img); err != nil {
			panic(err)
		}
		f.Close()
		f, _ = os.Create("gen-scan-" + name + ".jpg")
		if err := jpeg.Encode(f, img, &jpeg.Options{Quality: 85}); err != nil {
			panic(err)
		}
		f.Close()
	}
}
