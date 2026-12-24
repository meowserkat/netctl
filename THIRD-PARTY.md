# Third-party design and assets

The dashboard's look follows two MIT-licensed React component libraries. netctl doesn't ship their
code as is: the tokens and chart styling were rebuilt in plain CSS and SVG in `web/`.

- **BoardUI** (https://www.boardui.com, https://github.com/BoardUI/boardui): colors, type scale,
  radii, shadows, stat tiles. Only the free, MIT-licensed part was used, nothing from BoardUI Pro.
  Copyright (c) 2026 Mertcan Dundar Esmergul (BoardUI)
- **EvilCharts** (https://evilcharts.com, https://github.com/legions-developer/evilcharts): chart
  gradients, patterns, glow, reveal and tooltip styling. Copyright (c) 2026 Gurbinder

`web/inter.woff2` is the Latin subset of the **Inter** typeface, under the SIL Open Font License 1.1;
its license is in `web/inter-LICENSE.txt`.

## MIT License (BoardUI and EvilCharts)

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
