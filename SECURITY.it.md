# Sicurezza

[English](SECURITY.md) · **Italiano**

## Segnalare una vulnerabilità

Segnalala in privato, con GitHub: apri la scheda **Security** di questo repository e scegli
**Report a vulnerability**. La segnalazione la vedete solo tu e chi mantiene il progetto.

Non aprire una issue pubblica per una vulnerabilità, e non descriverla in una pull request o
in una discussione. Non c'è un indirizzo email per le segnalazioni: il modulo di GitHub è
l'unico canale.

Scrivi che cosa hai trovato, su quale piattaforma (Linux o Android, con le versioni), con
quale versione di Personal, e i passi o la skill che lo mostrano. Una skill scritta per la
prova è la dimostrazione migliore.

## Che cosa conta come vulnerabilità

Personal fa girare skill scaricate da repository che non controlla, quindi il confine attorno
a ogni skill è ciò che conta di più. Contano:

- una skill che legge o cambia i dati di un'altra skill, o dell'app;
- una skill che raggiunge un host che il suo manifest non dichiara, o aggira i limiti che
  l'app mette alle sue richieste di rete;
- una skill che esce dal suo riquadro: fa girare codice nella pagina dell'app, chiama i
  comandi dell'app senza passare da `window.personal`, o apre una pagina che l'app non ha
  aperto per lei;
- un'installazione o un aggiornamento che non corrisponde a ciò che hai approvato: altri
  file, altri permessi, un altro repository, dati azzerati senza il tuo sì;
- su Linux e Android, una skill installata o aggiornata da un catalogo firmato senza la chiave
  di quel catalogo: un elenco di skill che la chiave non ha firmato, una chiave accettata che
  non lo era, un elenco più vecchio preso per uno più nuovo;
- un file di backup che, importato, fa più di ciò che l'app dice: scrive fuori dai dati di
  quella skill, o scrive qualcosa prima della tua conferma;
- l'app che manda i tuoi dati in un posto di cui non sei stato avvisato.

Non contano:

- un programma che può già scrivere nella cartella dei dati dell'app o nei suoi file sul
  dispositivo: può cambiare Personal come può cambiare ogni altro tuo programma;
- ciò che una skill fa dentro i permessi che hai approvato: chi tiene la chiave di un catalogo
  che hai aggiunto (per un catalogo non firmato, chi controlla il suo repository) decide
  quali skill arrivano e, con gli aggiornamenti automatici accesi, quando gira una versione
  nuova;
- i limiti già scritti nel README, in «Limiti noti», a meno che tu trovi il modo di fare più
  di ciò che dicono;
- problemi che vogliono una build modificata di Personal, o un dispositivo già compromesso.

Nel dubbio, segnala: la risposta dirà da che parte sta.

## Versioni supportate

Le correzioni arrivano solo sull'ultima versione pubblicata. Le versioni `0.y.z` sono di
prova: una correzione arriva come versione nuova, non come modifica di una vecchia.

## Che cosa aspettarsi

Personal lo mantiene una persona sola, nel tempo libero. Ogni segnalazione viene letta, ma
non ci sono tempi di risposta promessi né premi. Quando una segnalazione è confermata, la
correzione esce in una versione nuova, e chi l'ha fatta viene citato, se lo desidera.
