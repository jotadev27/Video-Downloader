(() => {
    const videos = [...document.querySelectorAll('video')];
    const shown = v => v.getClientRects().length && getComputedStyle(v).visibility !== 'hidden';
    const area = v => { const r = v.getBoundingClientRect(); return shown(v) ? r.width*r.height : 0; };
    const links = values => values.filter(Boolean).flatMap(value => {
        try { return [new URL(value, document.baseURI).href]; } catch { return []; }
    }).filter(value => /^https?:/.test(value));
    const hasSource = v => !!(v.currentSrc || v.src || v.querySelector('source[src]'));
    // The main player is the largest one, even before it has a source.
    const main = [...videos].sort((a,b) => area(b)-area(a) || Number(b.controls)-Number(a.controls)
        || Number(hasSource(b))-Number(hasSource(a)))[0];
    if (main && !main.__videodownloaderStarted) {
        main.__videodownloaderStarted = true;
        main.muted = true;
        main.play().catch(() => {});
    }
    const finite = value => Number.isFinite(value) ? value : 0;
    return JSON.stringify({
        title: document.title, page: location.href, userAgent: navigator.userAgent,
        count: videos.length, pending: !!main && !hasSource(main), area: main ? area(main) : 0,
        duration: finite(main?.duration), videoHeight: main?.videoHeight || 0, currentSrc: main?.currentSrc || '',
        posters: links([main?.poster, main?.getAttribute('data-poster')]),
        covers: links([...document.querySelectorAll('meta[property="og:image"], '
            + 'meta[property="og:image:secure_url"], meta[name="og:image"], '
            + 'meta[name="twitter:image"], meta[property="twitter:image"], '
            + 'meta[itemprop="thumbnailUrl"], link[rel="image_src"]')].map(e => e.content || e.href)),
        media: [...videos.flatMap(v => [v.currentSrc, ...[...v.querySelectorAll('source')].map(s => s.src)])
                .filter(u => /^https?:/.test(u)),
            ...performance.getEntriesByType('resource').map(e => e.name)
                .filter(u => /\.(m3u8|mpd|mp4|webm)(?:\?|$)/i.test(u))]
    });
})()
