"""Eğitim/test ifade listeleri. Her öğe: (metin, espeak sesi). Eğitim ve test cümleleri ayrıktır."""
import json, sys

POS_EN = ["hey ultron", "hey, ultron", "hey ultron!", "hay ultron", "hey ultrun", "hey altron", "hey ultrone", "heyy ultron", "hey ultron."]
POS_TR = ["hey ultron", "hey ultrın", "hey ültron", "hey altron", "hey ultrun", "hey, ultron", "hey ultron!", "hay ultron", "hey ultırn", "he ultron"]

CONF_EN = ["ultra", "hey ulti", "hey jarvis", "ultron", "hey ortam", "hey ultimate", "altron", "hey alexa", "hey google", "hey siri",
           "hey", "hey ultra", "hey ulster", "hey electron", "ultrasonic", "hey patron", "hey milton", "hey elton", "hey ultimo",
           "okay ultron", "hey cortana", "hey computer", "hey ultrascan", "ultraman", "hey tron", "hey ultr", "hey ul", "ultra tron",
           "hey otron", "hey neutron", "hey upton", "hey alton", "hey outron", "hey ulrich", "hey ultrawide", "ultron is a robot"]
CONF_TR = ["ultra", "hey ulti", "hey jarvis", "ultron", "hey ortam", "hey ultimatum", "altron", "hey alexa", "hey google", "hey siri",
           "hey", "hey ultra", "hey ultrason", "hey elektron", "ultrasonik", "hey patron", "hey milton", "hey elton", "hey altın",
           "hey ortak", "hey ulaş", "hey uzman", "hey ultrabook", "hey utron", "hey ultr", "hey ul", "hey otron", "hey nötron",
           "ultron nedir", "hey cortana", "hey bilgisayar", "tamam ultron değil", "hey ultan", "hey ulrich", "hey kütür", "hey ülkem",
           "hey tron", "hey tren", "hey altron mu", "hey kontrol", "alo ultra"]

TR_TRAIN = """bugün hava çok güzel, dışarı çıkıp yürüyüş yapmak istiyorum
yarın sabah saat dokuzda toplantımız var, lütfen geç kalma
bu bilgisayarın ekran kartı oldukça güçlü ve sessiz çalışıyor
akşam yemeğinde makarna ve salata yapmayı düşünüyorum
dün gece bir film izledim ama sonunu pek beğenmedim
lütfen bu dosyayı bana e-posta ile gönderebilir misin
okulda yeni dönem için ders programı açıklandı
mutfaktaki lambayı kapatmayı unutmuşum, birisi kapatsın
bu hafta sonu ailecek denize gitmeyi planlıyoruz
telefonumun şarjı bitmek üzere, şarj aleti nerede
arkadaşım bana yeni bir oyun önerdi, denemek istiyorum
internet bağlantısı yine koptu, modemi yeniden başlatmam gerek
çay demlemek için su kaynatıyorum, sen de ister misin
proje ödevini teslim etmeden önce bir daha kontrol edeceğim
müzik sesini biraz kısar mısın, ders çalışmaya çalışıyorum
bu kod neden hata veriyor anlamıyorum, birlikte bakalım mı
sabah erkenden kalkıp spor yapmak bana çok iyi geliyor
yeni aldığım klavyenin tuşları çok rahat ve hızlı
yağmur başladı, şemsiyeni yanına almayı unutma
bugün markete gidip süt ve ekmek almamız lazım
bu şarkıyı daha önce bir yerde duymuştum ama hatırlayamıyorum
doktor randevum perşembe günü öğleden sonra
uzun zamandır kitap okumuyorum, bu akşam biraz okuyacağım
komşumuzun kedisi her sabah bahçemize geliyor
bilgisayarı yeniden başlatınca sorun düzeldi galiba
film başlamadan önce patlamış mısır yapalım
trafik çok yoğundu, işe yarım saat geç kaldım
şu an ne yaptığını anlatır mısın, çok merak ettim
yarınki sınav için konuları tekrar etmem gerekiyor
bu sene tatilde dağlara gitmek istiyorum
kahve içmek için bir kafeye gidelim mi
program kapanmadan önce dosyayı kaydetmeyi unutma
yazıcıdan kağıt sıkıştı, yardım eder misin
oyun çok güzel ama bazen takılıyor, ayarlarını düşürmem lazım
yeni telefon kamerası gerçekten çok net fotoğraf çekiyor
sınıfta herkes sessizce hocanın anlattıklarını dinliyordu
saat kaç oldu, yoksa geç mi kaldık
evin anahtarını çantamın içine koymuştum ama bulamıyorum
şu videoyu bitirince seninle konuşurum
bu hafta çok yoruldum, hafta sonu dinlenmek istiyorum
dışarıda güneş açtı, camı biraz açalım
kardeşim bana yeni bir kulaklık aldı, sesi harika
toplantı notlarını herkese göndermeyi unutmayalım
internetten bir şeyler araştırıyorum, birazdan dönerim
bu haftaki maçı izledin mi, çok heyecanlıydı
sabahları kahvaltı yapmadan evden çıkmamaya çalışıyorum
yeni açılan restoranın yemekleri çok lezzetliymiş
şu masanın üstündeki kitapları rafa koyar mısın
bilgisayar oyunları hakkında uzun bir sohbet ettik
elektrik faturası bu ay biraz yüksek geldi
ultra geniş ekranlı yeni bir monitör almayı düşünüyorum
altın fiyatları bugün yine yükseldi
ultrason sonuçları gayet iyi çıktı, doktor memnun kaldı
ortam çok gürültülü, biraz dışarı çıkalım
patron toplantıdan sonra bizimle konuşmak istiyormuş
nötron yıldızları ve kara delikler hakkında bir belgesel izledim
elektron mikroskobu ile çekilmiş fotoğraflar çok ilginçti
alo, beni duyuyor musun, ses çok kötü geliyor
uyku düzenim bozuldu, geceleri geç yatıyorum
bu cümleyi yazıya çevirmeni istiyorum, sonra göndereceğim
hatırlatıcı kur, yarın sabah ilaçlarımı almayı unutmayayım
neden bu kadar yavaş çalışıyor bu bilgisayar
oyun sırasında ekran donuyor, sürücüyü güncellemem lazım
çocuklar bahçede top oynuyor, sesleri buraya kadar geliyor
cuma günü arkadaşlarla buluşup bir şeyler yiyeceğiz
şarkı sözlerini ezberlemek için tekrar tekrar dinledim
yeni sezonun ilk bölümünü izlemek için sabırsızlanıyorum
kitaplığın en üst rafındaki kutuyu indirir misin
bu fotoğrafı çektiğimde hava çok daha karanlıktı
çamaşırları makineye atıp ütü yapmaya başladım
ders çalışırken telefonuma bakmamaya özen gösteriyorum
bu kadar uzun süre beklemek gerçekten sinir bozucu
yarın yağmur yağarsa pikniği ertelemek zorunda kalacağız""".split("\n")

TR_TEST = """hafta sonu için hava durumu nasıl olacak
yeni aldığım ayakkabılar ayağımı biraz sıkıyor
sana söylemem gereken önemli bir şey var
masaüstündeki klasörü yanlışlıkla silmişim
bu akşam eve gelirken ekmek alabilir misin
sınav sonuçları açıklandı ve çok mutluyum
yazılım geliştirmek gerçekten çok keyifli bir iş
annem bugün bize börek yapacağını söyledi
telefonumda yer kalmadı, fotoğrafları silmem lazım
oyundaki son bölümü bir türlü geçemiyorum
kütüphaneye gidip birkaç kitap ödünç alacağım
şirketin yeni projesi hakkında bir toplantı yapacağız
dün akşam arkadaşımla uzun bir yürüyüşe çıktık
ultra hızlı internet paketine geçmeyi düşünüyorum
patronun yeni kararı herkesi şaşırttı
elektronik eşyaların garanti belgelerini sakla
bu şarkının sözleri çok anlamlı, tekrar dinleyelim
yarın sabah erkenden yola çıkmamız gerekiyor
şu an evde kimse yok, sonra arayabilir misin
kahvaltıda peynir ve zeytin yedim
bilgisayarın fanı çok ses çıkarıyor, temizlemek lazım
bu proje için yeni bir arayüz tasarlamamız gerekiyor
televizyonda güzel bir belgesel var, izlemek ister misin
çantamı arabada unuttum, hemen gidip alıyorum
mikrofon ayarlarını kontrol edip sana geri döneceğim
komşular yukarıda yine mobilya taşıyor
bütün gün çalıştım ama işlerin yarısı bile bitmedi
haftaya sınav olduğunu yeni öğrendim
şu çiçekleri sulamayı unutma, çok kurumuşlar
yüksek sesle müzik dinlemek kulaklarıma zarar veriyor""".split("\n")

EN_NEG_TRAIN = ["the weather is nice today", "please send me the file by email", "I will be there in five minutes", "turn off the lights",
    "what time is the meeting tomorrow", "play some music please", "I think the computer is broken", "let us go for a walk",
    "can you hear me now", "this is a very long sentence about nothing in particular", "open the door", "my name is Tony and I like robots",
    "the quick brown fox jumps over the lazy dog", "we need to talk about the project", "where did you put my keys",
    "set a timer for ten minutes", "tell me a joke", "the ultimate guide to cooking", "ultra high definition television",
    "he is a patron of the arts", "an electron has negative charge", "turn the volume down", "good morning everyone", "thank you very much"]
EN_NEG_TEST = ["it is raining outside", "call me when you arrive", "I need a new keyboard", "the battery is almost empty",
    "she said hello and left the room", "we watched a movie last night", "ultra marathon runners train for years", "the robot walked across the room",
    "what is the capital of france", "please close the window", "the neutron star is dense", "my friend lives in london"]

def L(items, voice):
    return [[t, voice] for t in items]

def build(split):
    if split == "train":
        pos = L(POS_EN, "en-us") * 2 + L(POS_TR, "tr") * 3
        neg = L(CONF_EN, "en-us") + L(CONF_TR, "tr") * 2 + L(TR_TRAIN, "tr") * 2 + L(EN_NEG_TRAIN, "en-us")
        cont = L(TR_TRAIN, "tr") + L(EN_NEG_TRAIN, "en-us")
    else:
        pos = L(POS_EN, "en-us") + L(POS_TR, "tr") * 2
        neg = L(CONF_EN, "en-us") + L(CONF_TR, "tr") + L(TR_TEST, "tr") * 3 + L(EN_NEG_TEST, "en-us")
        cont = L(TR_TEST, "tr") + L(EN_NEG_TEST, "en-us")
    return pos, neg, cont

if __name__ == "__main__":
    out = sys.argv[1]
    for sp in ("train", "test"):
        for name, v in zip(("pos", "neg", "cont"), build(sp)):
            json.dump(v, open(f"{out}/{sp}_{name}.json", "w", encoding="utf-8"), ensure_ascii=False)
