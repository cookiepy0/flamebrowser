this._hd=this._hd||{};(function(_){var window=this;
try{
_.v("lOO0Vd");
_.rub=new _.Lg(_.jTa);
_.w();
}catch(e){_._DumpException(e)}
try{
_.v("P6sQOc");
var uub=function(a){if(a.YKb){let b=Date.now()-a.ASc;return a.YKb(a.cYa+1,b)}return Math.random()*Math.min(a.KBc*Math.pow(a.ujb,a.cYa),a.oGc)},vub=class{constructor(a,b,c,d,e,f){this.LHa=a;this.KBc=b;this.ujb=c;this.oGc=d;this.gOc=e;this.YKb=f||null;this.ASc=Date.now();this.cYa=0;this.ZKb=uub(this)}wqb(){return this.cYa}noa(a){return this.cYa>=this.LHa?!1:a!=null?!!this.gOc[a]:!0}},wub=function(a){var b={};_.Pg(a.oa(),e=>{b[e]=!0});var c=a.ta(),d=a.va();return new vub(a.na(),_.jf(c.getSeconds())*
1E3,a.la(),_.jf(d.getSeconds())*1E3,b)},xub=new _.Cr("retryConfigOverrides"),yub=function(a,b,c,d){return c.then(e=>e,e=>{if(e instanceof _.ij){if(!e.status||!d.noa(e.status.la()))throw e;}else if("function"==typeof _.Eqb&&e instanceof _.Eqb)switch(e.ka){case 103:case 7:case 10:case 101:case 105:case 408:case 425:case 429:case 502:case 503:case 504:break;default:throw e;}if(d&&!d.noa())return _.si(e);var f=d.ZKb;return(new _.Fh(g=>{setTimeout(g,f)})).then(()=>{if(!d.noa())throw Error("mf`"+d.LHa);
++d.cYa;d.ZKb=uub(d);var g=d.wqb();b=_.Er(b,_.HYa,g);return yub(a,b,a.fetch(b),d)})})};
_.Ng(class{constructor(){this.ka=_.ug(_.qub);this.la=_.ug(_.rub);this.Hc=null;var a=_.ug(_.fpb);this.fetch=a.fetch.bind(a)}vwa(a,b){if(this.la.getType(a.jm())!==1)return new _.Qs(a,null,0);var c=this.ka.iRa(),d=_.Fr(a,xub),e=null;if(_.QCa&&d?.maxAttempts!=null&&d.maxAttempts<=1)return new _.Qs(a,null,0);if(d){e={};if(d.fOc)for(var f of d.fOc)e[f]=!0;else if(c)for(var g of c.oa())e[g]=!0;f=1;g=0;let h=Infinity,k=2;if(c){f=c.na()||f;let m=c.Ca()?.getSeconds();g=_.jf(c.Fa().getSeconds())*1E3;h=m!=null?
_.jf(m)*1E3:h;k=c.la()||k}e=new vub(d.maxAttempts??f,d.BGd??g,d.yBd??k,d.bId??h,e,d.xBd)}else c&&(e=wub(c));if(!e||!e.noa())return new _.Qs(a,null,0);b=yub(this,a,b,e);return new _.Qs(a,b,2)}},_.sub);
_.w();
}catch(e){_._DumpException(e)}
})(this._hd);
// Google Inc.
