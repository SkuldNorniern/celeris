/* Exact minified webpack runtime pieces (DuckDuckGo wpm.main), copied from the live bundle. */
var e = {8792: 0}, t = [], l = {};
l.m = {}; l.o = (e, t) => Object.prototype.hasOwnProperty.call(e, t);
l.O=(e,n,r,a)=>{if(!n){var i=1/0;for(d=0;d<t.length;d++){n=t[d][0],r=t[d][1],a=t[d][2];for(var o=!0,s=0;s<n.length;s++)(!1&a||i>=a)&&Object.keys(l.O).every(e=>l.O[e](n[s]))?n.splice(s--,1):(o=!1,a<i&&(i=a));if(o){t.splice(d--,1);var c=r();void 0!==c&&(e=c)}}return e}a=a||0;for(var d=t.length;d>0&&t[d-1][2]>a;d--)t[d]=t[d-1];t[d]=[n,r,a]};
l.O.j=t=>0===e[t];
var installChunk = (t,n)=>{var r,a,i=n[0],o=n[1],s=n[2],c=0;if(i.some(t=>0!==e[t])){for(r in o)l.o(o,r)&&(l.m[r]=o[r]);if(s)var d=s(l)}for(t&&t(n);c<i.length;c++)a=i[c],l.o(e,a)&&e[a]&&e[a][0](),e[a]=0;return l.O(d)};
