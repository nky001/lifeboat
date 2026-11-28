FROM python:3.13-alpine
RUN pip install --no-cache-dir pg8000==1.31.2
ARG APP_VERSION
ENV APP_VERSION=$APP_VERSION
COPY app.py /app/app.py
USER nobody
CMD ["python", "-u", "/app/app.py"]
