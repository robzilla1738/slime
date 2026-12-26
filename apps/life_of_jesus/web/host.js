// Browser bindings. All geometry, rasterization, particles, audio samples, story
// data, chapter timing, gestures, icons and sizing come from the two cartridges.
const $ = selector => document.querySelector(selector)
const decode = data => Uint8Array.from(atob(data), c => c.charCodeAt(0))
const root = document.documentElement
const notice = $('#notice')
function report(error) {
  console.error(error)
  notice.textContent = 'The scene could not load. Reopen the file in a current browser.'
}

async function mount() {
  const offline = location.protocol === 'file:'
  const original = offline ? '<!doctype html>'+root.outerHTML : ''
  const {instance} = await WebAssembly.instantiate(decode(STORY))
  const api = instance.exports
  const reserve = bytes => api.__slime_bump_alloc(bytes, 16)
  function slice(length) {
    const ptr = reserve(length * 4), ref = reserve(8)
    new Uint32Array(api.memory.buffer, ref, 2).set([ptr, length])
    return {ptr, ref, length}
  }
  const journey = reserve(64), string = reserve(8), frame = slice(10), layout = slice(9)
  const sprites = slice(64 * 256), flakes = slice(800 * 5), facets = slice(96)
  const text = new TextDecoder()
  function read(key, index) {
    api[key](string, index)
    const [at, n] = new Uint32Array(api.memory.buffer, string, 2)
    return text.decode(Uint8Array.from(new Uint32Array(api.memory.buffer, at, n)))
  }
  function floats(s) { return new Float32Array(api.memory.buffer, s.ptr, s.length) }
  function icon(el, id) {
    const ns = 'http://www.w3.org/2000/svg'
    if (!el.querySelector('svg')) {
      const svg = document.createElementNS(ns, 'svg')
      svg.setAttribute('viewBox', '0 0 24 24')
      svg.setAttribute('aria-hidden', 'true')
      svg.append(document.createElementNS(ns, 'path'))
      el.prepend(svg)
    }
    el.querySelector('path').setAttribute('d', read('icon', id))
  }
  for (const el of document.querySelectorAll('[data-icon]')) icon(el, +el.dataset.icon)
  api.emblem(facets.ref)
  const paths = floats(facets)
  for (let i = 0; i < paths.length; i += 4) {
    const [x, y, a, b] = paths.subarray(i, i + 4)
    const ray = document.createElementNS('http://www.w3.org/2000/svg', 'path')
    ray.setAttribute('fill', 'currentColor')
    ray.setAttribute('stroke', 'none')
    ray.setAttribute('d', 'M0 0L'+a+' '+b+'L'+x+' '+y+'L'+(-a)+' '+(-b)+'Z')
    $('#mark').append(ray)
  }
  const glass = $('#glass'), screen = $('#scene'), sky = $('#night'), snow = $('#snow')
  const dust = snow.getContext('2d'), atlas = document.createElement('canvas')
  const motion = matchMedia('(prefers-reduced-motion: reduce)')
  const audio = $('#sound'), play = $('#play'), menu = $('#chapters'), timeline = $('#timeline')
  const pad = n => String(n).padStart(2, '0')
  const total = api.chapters()
  const hash = () => Number(location.hash.slice(1)) || Number(document.body.dataset.opening)
  api.reduced(journey, motion.matches)
  motion.onchange = () => api.reduced(journey, motion.matches)
  api.choose(journey, hash())
  addEventListener('hashchange', () => api.choose(journey, hash()))

  function display(canvas, pixels, width, height) {
    canvas.width = width
    canvas.height = height
    canvas.getContext('2d').putImageData(new ImageData(pixels, width, height), 0, 0)
  }
  api.sprites(sprites.ref)
  display(atlas, new Uint8ClampedArray(api.memory.buffer, sprites.ptr, sprites.length * 4), 256, 64)
  let chapter, diameter, box, previousTime = 0, renderKey, busy = true, needSky = true, pass = 0
  const url = URL.createObjectURL(new Blob([WORKER], {type:'text/javascript'}))
  const renderer = new Worker(url)
  renderer.onmessage = ({data}) => {
    busy = false
    if (data.ready) { URL.revokeObjectURL(url); return }
    const {image, width, height, id} = data
    if (id && id !== chapter) { renderKey = null; return }
    if (id) pass = data.next
    display(id ? screen : sky, new Uint8ClampedArray(image), width, height)
    if (id && screen.dataset.chapter !== String(id)) {
      screen.dataset.chapter = id
      show(screen)
    }
  }
  renderer.onerror = report
  renderer.postMessage({wasm:decode(GLOBE)})
  function render(id, angle, pitch, moving, ascent, close) {
    if (busy) return
    const width = floats(layout)[moving ? 6 : 5]
    const key = [id, angle, pitch, width, ascent, close].join()
    if (key === renderKey && needSky) {
      busy = true
      needSky = false
      renderer.postMessage({id:0, width:floats(layout)[7], height:floats(layout)[8]})
      return
    }
    if (key !== renderKey) pass = 0
    else if (moving || !pass || document.hidden) return
    busy = true
    renderKey = key
    renderer.postMessage({id, angle, pitch, width, height:width * 11 / 10, ascent, close, pass})
  }
  function show(el) {
    el.classList.remove('reveal')
    void el.offsetWidth
    el.classList.add('reveal')
  }
  function compose() {
    api.compose(innerWidth, innerHeight, chapter, layout.ref)
    const [scale, d, h, portrait, body] = floats(layout)
    diameter = d
    root.classList.toggle('portrait', Boolean(portrait))
    root.style.setProperty('--s', scale)
    root.style.setProperty('--d', d+'px')
    root.style.setProperty('--title', h+'px')
    root.style.setProperty('--body', body+'px')
    box = glass.getBoundingClientRect()
  }
  function resize() {
    const ratio = Math.min(devicePixelRatio, 2)
    snow.width = innerWidth * ratio
    snow.height = innerHeight * ratio
    dust.scale(ratio, ratio)
    compose()
    needSky = true
  }
  addEventListener('resize', resize)
  addEventListener('scroll', () => { box = glass.getBoundingClientRect() }, {passive:true})
  function drawSnow() {
    dust.clearRect(0, 0, innerWidth, innerHeight)
    const n = api.flakes(journey, flakes.ref, innerWidth, innerHeight, box.x, box.y, diameter)
    const a = floats(flakes)
    for (let i = 0; i < n * 5; i += 5) {
      dust.globalAlpha = a[i+3]
      dust.drawImage(atlas, a[i+4], 0, 64, 64, a[i], a[i+1], a[i+2], a[i+2])
    }
  }
  for (let i = 1; i <= total; i++) {
    const title = read('title', i)
    for (const parent of [timeline, $('#entries')]) {
      const button = document.createElement('button')
      const label = document.createElement('span')
      button.dataset.ch = i
      button.setAttribute('aria-label', pad(i)+' '+title)
      if (parent === timeline) {
        button.className = 'stop'
        label.textContent = title
        button.append(label)
      } else {
        label.textContent = pad(i)
        button.append(label, title)
      }
      button.onclick = () => { api.choose(journey, i); menu.close() }
      parent.append(button)
    }
  }
  function chapterView(ch) {
    chapter = ch
    const title = read('title', ch)
    $('h1').textContent = title
    $('#narrative').textContent = read('story', ch)
    $('#chapter').textContent = 'Chapter '+pad(ch)
    $('#book span').textContent = read('passage', ch)
    $('#reference').textContent = read('verse', ch)
    $('blockquote').textContent = read('reading', ch)
    glass.setAttribute('aria-label', title+'. Shake the snow globe. Use A and D to turn it.')
    $('#count').replaceChildren(pad(ch), Object.assign(document.createElement('span'), {textContent:'/  '+total}))
    const next = api.forward(ch)
    $('#next span').textContent = read('label', next)
    icon($('#forward'), next)
    for (const item of document.querySelectorAll('[data-ch]')) {
      if (+item.dataset.ch === ch) item.setAttribute('aria-current','step')
      else item.removeAttribute('aria-current')
      item.classList.toggle('past', +item.dataset.ch < ch)
    }
    if (hash() !== ch) history.replaceState(null, '', '#'+ch)
    compose()
    show($('#text'))
  }
  function toggle(button, glyph, active) {
    if (button.dataset.glyph === String(glyph)) return
    button.dataset.glyph = glyph
    const on = glyph === active
    const label = read('label', glyph)
    if (button.querySelector('span')) button.querySelector('span').textContent = label
    icon(button, glyph)
    button.setAttribute('aria-pressed', !!on)
    button.setAttribute('aria-label', label)
    button.title = label
  }
  function update(time) {
    const paused = document.querySelector('dialog[open]') || document.hidden
    const dt = paused ? 0 : (time - previousTime) / 1000
    previousTime = time
    api.tick(journey, dt, frame.ref)
    const [ch, angle, pitch, moving, playing, audible, progress, shake, ascent, close] = floats(frame)
    if (ch !== chapter) chapterView(ch)
    toggle(play, playing, 9)
    toggle(audio, audible, 3)
    toggle($('#detail'), close, 16)
    timeline.style.setProperty('--progress', progress + '%')
    glass.style.transform = 'rotate('+shake+'rad)'
    render(ch, angle, pitch, moving, ascent, close === 16)
    drawSnow()
    requestAnimationFrame(update)
  }
  $('#detail').onclick = () => api.zoom(journey)
  $('#previous').onclick = () => api.back(journey)
  $('#next').onclick = () => api.advance(journey)
  play.onclick = () => api.play(journey)
  $('.index').onclick = () => menu.showModal()
  $('#book').onclick = () => $('#scripture').showModal()
  for (const dialog of document.querySelectorAll('dialog')) {
    dialog.querySelector('.close').onclick = () => dialog.close()
    dialog.addEventListener('click', e => {
      const r = dialog.getBoundingClientRect()
      if (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom) dialog.close()
    })
  }
  addEventListener('keydown', e => {
    if (document.querySelector('dialog[open]') || e.altKey || e.ctrlKey || e.metaKey) return
    switch(e.key) {
      case 'ArrowRight': api.advance(journey); break
      case 'ArrowLeft': api.back(journey); break
      case 'a': case 'A': api.turn(journey, -0.16); break
      case 'd': case 'D': api.turn(journey, 0.16); break
      case 'z': case 'Z': api.zoom(journey); break
      case 'Home': api.reset(journey); break
      default: return
    }
    e.preventDefault()
  })
  glass.onpointerdown = e => {
    if (!e.isPrimary || e.button !== 0) return
    glass.setPointerCapture(e.pointerId)
    api.begin(journey, e.clientX / diameter, e.clientY / diameter)
  }
  glass.onpointermove = e => {
    if (glass.hasPointerCapture(e.pointerId)) api.drag(journey, e.clientX / diameter, e.clientY / diameter)
  }
  glass.onpointerup = e => { if (e.isPrimary) api.release(journey, false) }
  glass.onlostpointercapture = e => { if (e.isPrimary) api.release(journey, true) }
  glass.ondblclick = () => api.reset(journey)
  glass.onclick = e => { if (e.detail === 0) api.shake(journey) }
  let context
  audio.onclick = async () => {
    try {
      if (!context) {
        context = new AudioContext()
        const rate = 24000, samples = slice(32 * rate)
        api.soundscape(samples.ref, rate)
        const buffer = context.createBuffer(1, samples.length, rate)
        buffer.copyToChannel(floats(samples), 0)
        const source = context.createBufferSource()
        source.buffer = buffer
        source.loop = true
        source.connect(context.destination)
        source.start()
      }
      if (floats(frame)[5] === 3) await context.suspend()
      else await context.resume()
      api.mute(journey)
    } catch (err) { message('Audio is unavailable in this browser.') }
  }
  let timeout
  function message(value) {
    clearTimeout(timeout)
    notice.textContent = value
    timeout = setTimeout(() => { notice.textContent = '' }, 3100)
  }
  if (offline) $('#share').setAttribute('aria-label', 'Save a shareable copy of this chapter')
  const expand = $('#expand')
  if (!document.fullscreenEnabled) expand.remove()
  expand.onclick = () => document.fullscreenElement ? document.exitFullscreen() : root.requestFullscreen()
  document.onfullscreenchange = () => toggle(expand, document.fullscreenElement ? 14 : 13, 14)
  $('#share').onclick = async () => {
    const title = document.title+' · '+read('title', chapter)
    try {
      if (offline) {
        const copy = original.replace(/data-opening="\d+"/, 'data-opening="'+chapter+'"')
        const link = document.createElement('a')
        link.href = URL.createObjectURL(new Blob([copy], {type:'text/html'}))
        link.download = 'The Life of Jesus.html'
        link.click()
        setTimeout(() => URL.revokeObjectURL(link.href), 10000)
        message('Saved a shareable copy that opens at chapter '+pad(chapter)+'.')
        return
      }
      const url = location.href.split('#')[0]+'#'+chapter
      if (navigator.share) await navigator.share({title, url})
      else if (navigator.clipboard) { await navigator.clipboard.writeText(url); message('Chapter link copied') }
      else { $('#link').value = url; $('#sharing').showModal(); $('#link').select() }
    } catch (err) { if (err.name !== 'AbortError') message('Sharing is unavailable in this browser.') }
  }
  for (const button of document.querySelectorAll('button[aria-label]')) button.title = button.getAttribute('aria-label')
  resize()
  update(performance.now())
}
mount().catch(report)
